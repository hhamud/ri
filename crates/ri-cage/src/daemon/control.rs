//! Control-plane: unix stream socket serving JSON lines.
//! Auth: SO_PEERCRED, root-only (v1).

use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};

use anyhow::Result;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};

use crate::daemon::{session, Daemon};
use crate::protocol::{Request, Response};
use std::sync::Arc;

pub async fn serve(socket: &Path, daemon: Arc<Daemon>) -> Result<()> {
    crate::daemon::ensure_socket_dir(socket)?;
    let listener = UnixListener::bind(socket)?;
    tracing::info!(socket = %socket.display(), "ri-cage control socket listening");
    loop {
        let (stream, _addr) = listener.accept().await?;
        let daemon = Arc::clone(&daemon);
        tokio::spawn(async move {
            if let Err(e) = handle(stream, daemon).await {
                tracing::debug!("control connection error: {e}");
            }
        });
    }
}

fn peer_uid(stream: &UnixStream) -> Option<u32> {
    let fd = stream.as_raw_fd();
    let mut cred: libc::ucred = unsafe { std::mem::zeroed() };
    let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    let rc = unsafe {
        libc::getsockopt(
            fd,
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&mut cred as *mut libc::ucred).cast(),
            &mut len,
        )
    };
    (rc == 0).then_some(cred.uid)
}

async fn handle(mut stream: UnixStream, daemon: Arc<Daemon>) -> Result<()> {
    if peer_uid(&stream) != Some(0) {
        let resp = Response::Error {
            message: "permission denied: control socket is root-only".into(),
        };
        let mut out = serde_json::to_vec(&resp)?;
        out.push(b'\n');
        stream.write_all(&out).await?;
        return Ok(());
    }
    let (rd, mut wr) = stream.split();
    let mut lines = BufReader::new(rd).lines();
    while let Some(line) = lines.next_line().await? {
        let resp = match serde_json::from_str::<Request>(&line) {
            Ok(req @ Request::Spawn { .. }) => {
                let session_id = match &req {
                    Request::Spawn { session_id, .. } => session_id.clone(),
                    _ => unreachable!(),
                };
                let execution = dispatch(req, &daemon);
                tokio::pin!(execution);
                // Poll execution first so launch cannot race ahead of a kill.
                // Both cancellation and disconnect terminate the entire cgroup.
                tokio::select! {
                    biased;
                    response = &mut execution => response,
                    _ = lines.next_line() => {
                        match daemon.kill(&session_id) {
                            Ok(()) => execution.await,
                            Err(error) => Response::Error {
                                message: format!("cancel failed: {error:#}"),
                            },
                        }
                    }
                }
            }
            Ok(req) => dispatch(req, &daemon).await,
            Err(e) => Response::Error {
                message: format!("bad request: {e}"),
            },
        };
        let mut out = serde_json::to_vec(&resp)?;
        out.push(b'\n');
        wr.write_all(&out).await?;
        wr.flush().await?;
    }
    Ok(())
}

async fn dispatch(req: Request, daemon: &Daemon) -> Response {
    match req {
        Request::Status => Response::Status {
            sessions: daemon.status(),
        },
        Request::Provision {
            session_id,
            uid,
            gid,
            policy_toml,
            timeout_secs,
        } => match daemon.provision(&session_id, uid, gid, &policy_toml, timeout_secs) {
            Ok(()) => Response::Ok {
                detail: format!("session {session_id} provisioned"),
            },
            Err(e) => Response::Error {
                message: format!("provision failed: {e:#}"),
            },
        },
        Request::DeProvision { session_id } => match daemon.deprovision(&session_id) {
            Ok(()) => Response::Ok {
                detail: format!("session {session_id} deprovisioned"),
            },
            Err(e) => Response::Error {
                message: format!("deprovision failed: {e:#}"),
            },
        },
        Request::PushPolicy {
            session_id,
            policy_toml,
        } => match daemon.push_policy(&session_id, &policy_toml) {
            Ok(()) => Response::Ok {
                detail: format!("session {session_id} policy updated"),
            },
            Err(e) => Response::Error {
                message: format!("policy update failed: {e:#}"),
            },
        },
        Request::Kill { session_id } => match daemon.kill(&session_id) {
            Ok(()) => Response::Ok {
                detail: format!("session {session_id} killed"),
            },
            Err(e) => Response::Error {
                message: format!("kill failed: {e:#}"),
            },
        },
        Request::WorkerCall {
            session_id,
            cwd,
            worker_bin,
            request,
            timeout_secs,
        } => {
            let Some(session) = daemon.session(&session_id) else {
                return Response::Error {
                    message: format!("unknown session {session_id}"),
                };
            };
            let timeout =
                std::time::Duration::from_secs(if timeout_secs == 0 { 30 } else { timeout_secs });
            match daemon
                .workers
                .call(daemon, &session, &worker_bin, &cwd, request, timeout)
                .await
            {
                Ok(response) => Response::WorkerResult { response },
                Err(e) => Response::Error {
                    message: format!("worker call failed: {e:#}"),
                },
            }
        }
        Request::Spawn {
            session_id,
            command,
            timeout_secs,
            cwd,
            tool,
        } => {
            let Some(session) = daemon.session(&session_id) else {
                return Response::Error {
                    message: format!("unknown session {session_id}"),
                };
            };
            let timeout = if timeout_secs == 0 {
                session.default_timeout_secs
            } else {
                timeout_secs
            };
            match session::spawn(daemon, &session, &command, timeout, cwd.as_deref()).await {
                Ok(r) => {
                    daemon.workers.mark_session_dirty(&session_id);
                    // Tool-attributed spawn audit record (plan §6.4): one
                    // JSONL line per spawn, alongside the eBPF denial events.
                    crate::daemon::record_spawn(
                        daemon,
                        &session,
                        tool.as_deref(),
                        &command,
                        cwd.as_deref(),
                        r.pid,
                    );
                    Response::Spawn {
                        exit_code: r.exit_code,
                        stdout: r.stdout,
                        stderr: r.stderr,
                        killed: r.killed,
                    }
                }
                Err(e) => {
                    daemon.workers.mark_session_dirty(&session_id);
                    Response::Error {
                        message: format!("spawn failed: {e:#}"),
                    }
                }
            }
        }
    }
}

pub fn socket_path_from_env() -> PathBuf {
    crate::daemon::default_socket_path()
}
