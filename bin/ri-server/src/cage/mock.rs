//! Mock ripd: a scripted unix-socket server speaking the control protocol.
//!
//! Lets the engine cage layer (client, provision, policy hot-swap, spawn
//! result mapping) be exercised exhaustively WITHOUT a kernel: every
//! response variant and error path is scripted.

#![cfg(test)]

use ri_cage::protocol::{Request, Response};
use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::Duration;

/// One scripted exchange: assert the next request matches `expect`, then
/// reply with `respond`.
pub struct Scripted {
    pub expect: String, // substring match against the serialized request
    pub respond: Response,
}

/// A mock daemon bound to a temp socket. Spawns a thread serving scripted
/// responses; records received requests for assertions.
pub struct MockRipd {
    pub socket: PathBuf,
    rx: mpsc::Receiver<String>,
    pub handle: Option<std::thread::JoinHandle<()>>,
    /// Keeps the socket's parent directory alive for the mock's lifetime.
    _dir: tempfile::TempDir,
    shutdown: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl MockRipd {
    /// Start a mock with the given script. Requests that arrive after the
    /// script is exhausted get `Response::Error { message: "script exhausted" }`.
    pub fn start(script: Vec<Scripted>) -> Self {
        let dir = tempfile::tempdir().expect("tempdir");
        let socket = dir.path().join("ripd.sock");
        let listener = UnixListener::bind(&socket).expect("bind mock socket");
        // Non-blocking accept loop with a hard deadline: dropping the mock
        // must never hang on a join() of a thread blocked in accept().
        listener
            .set_nonblocking(true)
            .expect("nonblocking listener");
        let (tx, rx) = mpsc::channel::<String>();
        let shutdown = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let shutdown_flag = shutdown.clone();
        let handle = std::thread::spawn(move || {
            let mut script: VecDeque<Scripted> = script.into();
            while !shutdown_flag.load(std::sync::atomic::Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, _addr)) => serve_conn(stream, &mut script, &tx, &shutdown_flag),
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });
        // Wait for the listener to be up (incoming() blocks until then anyway).
        Self {
            socket,
            rx,
            handle: Some(handle),
            _dir: dir,
            shutdown,
        }
    }

    /// Block until at least `n` requests have been received, returning all
    /// received requests (bounded wait).
    pub fn received(&self, n: usize) -> Vec<String> {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let mut out = Vec::new();
        while out.len() < n && std::time::Instant::now() < deadline {
            if let Ok(line) = self.rx.try_recv() {
                out.push(line);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        out
    }
}

impl Drop for MockRipd {
    fn drop(&mut self) {
        self.shutdown
            .store(true, std::sync::atomic::Ordering::Relaxed);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

fn serve_conn(
    stream: UnixStream,
    script: &mut VecDeque<Scripted>,
    tx: &mpsc::Sender<String>,
    shutdown: &std::sync::atomic::AtomicBool,
) {
    let peer = stream
        .local_addr()
        .map(|a| format!("{a:?}"))
        .unwrap_or_default();
    // Short read timeout so drop() never waits long for a blocked reader.
    let _ = stream.set_read_timeout(Some(Duration::from_millis(200)));
    let mut reader = BufReader::new(stream.try_clone().expect("clone stream"));
    let mut writer = stream;
    let mut line = String::new();
    loop {
        if shutdown.load(std::sync::atomic::Ordering::Relaxed) {
            break;
        }
        match reader.read_line(&mut line) {
            Ok(0) => break,
            Ok(_) => {}
            // Transient: the client may still be inside its non-blocking
            // connect dance. Retry unless the mock is being dropped (the
            // shutdown flag bounds drop() to one timeout interval).
            Err(e)
                if e.kind() == std::io::ErrorKind::WouldBlock
                    || e.kind() == std::io::ErrorKind::TimedOut =>
            {
                if shutdown.load(std::sync::atomic::Ordering::Relaxed) {
                    break;
                }
                continue;
            }
            Err(_) => break,
        }
        if line.is_empty() {
            continue;
        }
        let line = std::mem::take(&mut line);
        if std::env::var("RI_CAGE_MOCK_TRACE").is_ok() {
            let brief = serde_json::from_str::<ri_cage::protocol::Request>(&line)
                .map(|r| match &r {
                    ri_cage::protocol::Request::Provision { session_id, .. } => {
                        format!("provision {session_id}")
                    }
                    ri_cage::protocol::Request::Spawn {
                        session_id, cwd, ..
                    } => {
                        format!("spawn {session_id} cwd={cwd:?}")
                    }
                    ri_cage::protocol::Request::PushPolicy { session_id, .. } => {
                        format!("push {session_id}")
                    }
                    other => format!("{other:?}"),
                })
                .unwrap_or_else(|e| format!("unparseable: {e}"));
            eprintln!("MOCK-REQ peer={peer} {brief}");
        }
        let _ = tx.send(line.clone());
        // Parse to a Request to decide the reply; junk gets an Error.
        let reply = match serde_json::from_str::<Request>(&line) {
            Ok(_) => {
                // Peek-then-pop: a stray request (e.g. a Status probe from
                // a parallel test) must NOT consume the scripted entry —
                // popping first made one mismatch burn the next expected
                // exchange and shifted every later test request.
                match script.front() {
                    Some(next) if line.contains(&next.expect) => {
                        let next = script.pop_front().expect("peeked entry exists");
                        next.respond
                    }
                    Some(next) => Response::Error {
                        message: format!(
                            "mock: expected request containing {:?}, got {line}",
                            next.expect
                        ),
                    },
                    None => Response::Error {
                        message: "mock: script exhausted".into(),
                    },
                }
            }
            Err(e) => Response::Error {
                message: format!("mock: bad request: {e}"),
            },
        };
        let mut out = serde_json::to_vec(&reply).expect("serialize mock reply");
        out.push(b'\n');
        if writer.write_all(&out).is_err() {
            break;
        }
        let _ = writer.flush();
    }
}

/// A cage config pointed at this mock and a per-test scratch directory.
///
/// Tests pass this directly to `CageCoordinator::new`; no process-global
/// configuration or test lock is needed.
pub fn config_for(socket: &std::path::Path, scratch: &std::path::Path) -> super::CageConfig {
    super::CageConfig {
        socket: socket.to_path_buf(),
        scratch_dir: scratch.to_path_buf(),
        ..super::CageConfig::default()
    }
}
