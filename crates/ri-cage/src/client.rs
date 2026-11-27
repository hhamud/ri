//! Control-socket client (used by the ripd CLI and ri-engine).
//!
//! Every operation is bounded: connects use a non-blocking socket + poll,
//! reads use SO_RCVTIMEO. The deadline derives from the request — a Spawn
//! with `timeout_secs = 120` legitimately takes two minutes (the daemon
//! answers only after the command finishes), so its read timeout is
//! `timeout_secs + margin`; everything else is short.

use std::io::{BufRead, BufReader, Write};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::Duration;

use anyhow::{Context as _, Result};

use crate::protocol::{Request, Response};

pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(10);
/// Margin added to Spawn deadlines (the daemon itself waits
/// `timeout_secs + 2` before cgroup-killing the command).
const SPAWN_MARGIN: Duration = Duration::from_secs(15);

pub fn request(socket: &Path, req: &Request) -> Result<Response> {
    request_with_timeout(socket, req, timeout_for(req))
}

/// The deadline for a request: Spawn responses only arrive after the
/// command finishes (the daemon itself waits `timeout_secs + 2`), so the
/// deadline derives from the request; everything else is short.
pub fn timeout_for(req: &Request) -> Duration {
    match req {
        Request::Spawn { timeout_secs, .. } => {
            Duration::from_secs((*timeout_secs).max(1)) + SPAWN_MARGIN
        }
        Request::WorkerCall { timeout_secs, .. } => {
            let secs = if *timeout_secs == 0 {
                30
            } else {
                *timeout_secs
            };
            Duration::from_secs(secs) + SPAWN_MARGIN
        }
        _ => DEFAULT_TIMEOUT,
    }
}

pub fn request_with_timeout(socket: &Path, req: &Request, timeout: Duration) -> Result<Response> {
    let stream = connect_with_timeout(socket, timeout)
        .with_context(|| format!("connect to ri-cage control socket {}", socket.display()))?;
    let mut stream = stream;
    set_rw_timeouts(&stream, timeout)?;

    let mut line = serde_json::to_vec(req)?;
    line.push(b'\n');
    stream.write_all(&line)?;
    stream.flush()?;

    let mut reader = BufReader::new(stream);
    let mut resp = String::new();
    reader
        .read_line(&mut resp)
        .with_context(|| format!("read control response (deadline {timeout:?})"))?;
    serde_json::from_str(&resp).context("parse control response")
}

/// Connect with a bounded non-blocking connect + poll loop. A wedged daemon
/// (accept queue full) must fail with a timeout, never hang the caller.
fn connect_with_timeout(socket: &Path, timeout: Duration) -> Result<UnixStream> {
    use std::os::unix::ffi::OsStrExt as _;
    let path_bytes = socket.as_os_str().as_bytes();
    // struct sockaddr_un: sun_family (u16, AF_UNIX) + sun_path (NUL-
    // terminated). 108 = sizeof(sun_path) for Linux.
    if path_bytes.len() >= 108 {
        anyhow::bail!("socket path too long: {}", socket.display());
    }
    let mut sockaddr: Vec<u8> = Vec::with_capacity(path_bytes.len() + 3);
    sockaddr.extend_from_slice(&(libc::AF_UNIX as u16).to_ne_bytes()); // sun_family
    sockaddr.extend_from_slice(path_bytes); // sun_path
    sockaddr.push(0); // NUL terminator
    let mut addr = [0u8; 110];
    addr[..sockaddr.len()].copy_from_slice(&sockaddr);

    let fd = unsafe { libc::socket(libc::AF_UNIX, libc::SOCK_STREAM, 0) };
    if fd < 0 {
        anyhow::bail!("socket() failed: {}", std::io::Error::last_os_error());
    }
    unsafe {
        libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC);
        let flags = libc::fcntl(fd, libc::F_GETFL, 0);
        libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK);
    }
    let rc = unsafe { libc::connect(fd, addr.as_ptr().cast(), sockaddr.len() as libc::socklen_t) };
    if rc != 0 {
        let err = std::io::Error::last_os_error();
        if err.raw_os_error() != Some(libc::EINPROGRESS) {
            unsafe { libc::close(fd) };
            anyhow::bail!("connect() failed: {err}");
        }
        // EINPROGRESS: wait for writability up to the deadline.
        let mut pfd = libc::pollfd {
            fd,
            events: libc::POLLOUT,
            revents: 0,
        };
        let ms = timeout.as_millis().min(i32::MAX as u128) as i32;
        let rc = unsafe { libc::poll(&mut pfd, 1, ms) };
        if rc <= 0 {
            unsafe { libc::close(fd) };
            anyhow::bail!(
                "connect timed out after {timeout:?} (daemon wedged? stale socket file?)"
            );
        }
        // Check the socket error via SO_ERROR.
        let mut soerr: libc::c_int = 0;
        let mut len = std::mem::size_of::<libc::c_int>() as libc::socklen_t;
        let rc = unsafe {
            libc::getsockopt(
                fd,
                libc::SOL_SOCKET,
                libc::SO_ERROR,
                (&mut soerr as *mut libc::c_int).cast(),
                &mut len,
            )
        };
        if rc != 0 || soerr != 0 {
            unsafe { libc::close(fd) };
            anyhow::bail!(
                "connect failed: {}",
                if soerr != 0 {
                    std::io::Error::from_raw_os_error(soerr)
                } else {
                    std::io::Error::last_os_error()
                }
            );
        }
    }
    // Clear O_NONBLOCK: subsequent I/O is blocking with SO_RCVTIMEO bounds.
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL, 0) };
    if flags >= 0 {
        unsafe { libc::fcntl(fd, libc::F_SETFL, flags & !libc::O_NONBLOCK) };
    }
    Ok(unsafe { UnixStream::from_raw_fd(fd) })
}

fn set_rw_timeouts(stream: &UnixStream, timeout: Duration) -> Result<()> {
    let tv = libc::timeval {
        tv_sec: timeout.as_secs().min(libc::time_t::MAX as u64) as libc::time_t,
        tv_usec: timeout.subsec_micros() as libc::suseconds_t,
    };
    let fd = stream.as_raw_fd();
    for level in [libc::SOL_SOCKET, libc::SOL_SOCKET] {
        for opt in [libc::SO_RCVTIMEO, libc::SO_SNDTIMEO] {
            let rc = unsafe {
                libc::setsockopt(
                    fd,
                    level,
                    opt,
                    (&tv as *const libc::timeval).cast(),
                    std::mem::size_of::<libc::timeval>() as libc::socklen_t,
                )
            };
            if rc != 0 {
                anyhow::bail!("setsockopt failed: {}", std::io::Error::last_os_error());
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn require_unix_socket(test: &str) -> bool {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("probe.sock");
        match UnixListener::bind(&path) {
            Ok(listener) => {
                drop(listener);
                true
            }
            Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => {
                eprintln!("skipping {test}: Unix sockets unavailable: {error}");
                false
            }
            Err(error) => panic!("could not verify Unix socket support: {error}"),
        }
    }
    use std::os::unix::net::UnixListener;

    /// A live listener that accepts connections but never answers: the
    /// client must time out, not hang.
    #[test]
    fn silent_listener_times_out() {
        if !require_unix_socket("silent_listener_times_out") {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sock");
        let listener = UnixListener::bind(&path).unwrap();
        // Non-blocking accept loop with a hard deadline: the test thread
        // must never be left join-ing a thread that blocks in accept().
        listener.set_nonblocking(true).unwrap();
        let acceptor = std::thread::spawn(move || {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while std::time::Instant::now() < deadline {
                match listener.accept() {
                    // One accepted (and ignored) connection is enough to
                    // exercise the silent-listener path.
                    Ok(_) => break,
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(std::time::Duration::from_millis(10));
                    }
                    Err(_) => break,
                }
            }
        });
        let start = std::time::Instant::now();
        let res = request_with_timeout(&path, &Request::Status, Duration::from_millis(300));
        let elapsed = start.elapsed();
        assert!(
            res.is_err(),
            "silent listener must produce an error: {res:?}"
        );
        assert!(
            elapsed < Duration::from_secs(5),
            "client must not hang on a silent listener (took {elapsed:?})"
        );
        let _ = acceptor.join();
    }

    /// A stale socket *file* (no listener) must fail fast, not hang.
    #[test]
    fn stale_socket_file_fails_fast() {
        if !require_unix_socket("stale_socket_file_fails_fast") {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sock");
        // Bind, then drop the listener without unlinking: the file remains.
        {
            let _listener = UnixListener::bind(&path).unwrap();
            // UnixListener::drop unlinks the path; emulate a SIGKILLed
            // daemon by binding via std and removing our own cleanup duty:
            // instead, just create a plain file at the socket path.
        }
        let _ = std::fs::remove_file(&path);
        std::fs::write(&path, b"stale").unwrap();
        let start = std::time::Instant::now();
        let res = request_with_timeout(&path, &Request::Status, Duration::from_secs(1));
        let elapsed = start.elapsed();
        assert!(res.is_err(), "stale socket must error: {res:?}");
        assert!(
            elapsed < Duration::from_secs(2),
            "must fail fast (took {elapsed:?})"
        );
    }

    /// Positive path: a live daemon answering Status — the full round-trip
    /// (connect, write, read, parse) must work. Guards against broken
    /// sockaddr layout / timeouts on the healthy path.
    #[test]
    fn live_listener_roundtrip() {
        if !require_unix_socket("live_listener_roundtrip") {
            return;
        }
        use std::io::Write;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sock");
        let listener = UnixListener::bind(&path).unwrap();
        let acceptor = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = String::new();
            use std::io::BufRead;
            {
                let mut reader = BufReader::new(&stream);
                let _ = reader.read_line(&mut buf).unwrap();
            }
            let reply = serde_json::to_vec(&Response::Status {
                sessions: Vec::new(),
            })
            .unwrap();
            stream.write_all(&reply).unwrap();
            stream.write_all(b"\n").unwrap();
            stream.flush().unwrap();
        });
        let res = request_with_timeout(&path, &Request::Status, Duration::from_secs(2));
        assert!(
            matches!(res, Ok(Response::Status { .. })),
            "live roundtrip failed: {res:?}"
        );
        acceptor.join().unwrap();
    }

    /// `request()` (the default-deadline entry point) end-to-end.
    #[test]
    fn request_default_deadline_roundtrip() {
        if !require_unix_socket("request_default_deadline_roundtrip") {
            return;
        }
        use std::io::Write;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sock");
        let listener = UnixListener::bind(&path).unwrap();
        let acceptor = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            use std::io::BufRead;
            let mut line = String::new();
            {
                let mut reader = BufReader::new(&stream);
                let _ = reader.read_line(&mut line).unwrap();
            }
            let reply = serde_json::to_vec(&Response::Ok {
                detail: "ok".into(),
            })
            .unwrap();
            stream.write_all(&reply).unwrap();
            stream.write_all(b"\n").unwrap();
            stream.flush().unwrap();
        });
        let resp = request(&path, &Request::Status).expect("default-deadline request");
        assert!(matches!(resp, Response::Ok { .. }), "{resp:?}");
        acceptor.join().unwrap();
    }

    #[test]
    fn timeout_for_derives_from_the_request() {
        use crate::protocol::Request as R;
        assert_eq!(timeout_for(&R::Status), DEFAULT_TIMEOUT);
        assert_eq!(
            timeout_for(&R::Spawn {
                session_id: "s".into(),
                command: "c".into(),
                timeout_secs: 120,
                cwd: None,
                tool: Some("bash".into())
            }),
            Duration::from_secs(120) + SPAWN_MARGIN
        );
        // 0 = session default: never a zero (or negative-margin) deadline.
        assert_eq!(
            timeout_for(&R::Spawn {
                session_id: "s".into(),
                command: "c".into(),
                timeout_secs: 0,
                cwd: None,
                tool: Some("bash".into())
            }),
            Duration::from_secs(1) + SPAWN_MARGIN
        );
    }

    /// A listener answering with junk must produce a parse error, not a
    /// panic or hang.
    #[test]
    fn junk_response_is_a_parse_error() {
        if !require_unix_socket("junk_response_is_a_parse_error") {
            return;
        }
        use std::io::{Read, Write};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sock");
        let listener = UnixListener::bind(&path).unwrap();
        let acceptor = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0u8; 4096];
            let _ = stream.read(&mut request);
            stream.write_all(b"this is not json\n").unwrap();
            stream.flush().unwrap();
        });
        let res = request_with_timeout(&path, &Request::Status, Duration::from_secs(2));
        let err = res.expect_err("junk response must error");
        assert!(
            format!("{err:#}").contains("parse control response"),
            "{err:#}"
        );
        acceptor.join().unwrap();
    }

    /// Socket paths longer than the kernel sun_path limit are rejected
    /// up-front.
    #[test]
    fn too_long_socket_path_is_rejected() {
        let long = "/".to_string() + &"a".repeat(200) + ".sock";
        let res = request_with_timeout(Path::new(&long), &Request::Status, Duration::from_secs(1));
        let err = res.expect_err("overlong path must error");
        assert!(format!("{err:#}").contains("too long"), "{err:#}");
    }

    /// Missing socket path must fail fast with a clear error.
    #[test]
    fn missing_socket_fails_fast() {
        let start = std::time::Instant::now();
        let res = request_with_timeout(
            Path::new("/definitely/not/here.sock"),
            &Request::Status,
            Duration::from_secs(1),
        );
        assert!(res.is_err());
        assert!(start.elapsed() < Duration::from_secs(2));
    }
}
