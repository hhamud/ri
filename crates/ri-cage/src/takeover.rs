//! Daemon takeover helpers for `ripd reload` (client-side orchestration).
//!
//! Pure enough to unit-test against real unix sockets; the kernel-dependent
//! link swap lives in the daemon loader.

use std::path::Path;
use std::time::{Duration, Instant};

/// Identify the process serving `socket` via SO_PEERCRED on a probe
/// connection. Returns the server's pid, or None if the socket is missing,
/// stale (no listener), or the peer is not identifiable.
#[cfg(target_os = "linux")]
pub fn probe_listener_pid(socket: &Path) -> Option<u32> {
    use std::os::unix::net::UnixStream;
    let stream = UnixStream::connect(socket).ok()?;
    probe_pid(&stream)
}

/// SO_PEERCRED on an established connection (Linux only; elsewhere always
/// None — takeover is a Linux-gateway concept).
#[cfg(target_os = "linux")]
pub fn probe_pid(stream: &std::os::unix::net::UnixStream) -> Option<u32> {
    use std::os::fd::AsRawFd;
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
    (rc == 0 && cred.pid != 0).then_some(cred.pid as u32)
}

#[cfg(not(target_os = "linux"))]
pub fn probe_listener_pid(_socket: &Path) -> Option<u32> {
    None
}

/// SIGTERM the given pid and wait (bounded) for the socket path to
/// disappear — UnixListener::drop unlinks the path on exit.
pub fn terminate_and_wait(pid: u32, socket: &Path, wait: Duration) {
    unsafe { libc::kill(pid as i32, libc::SIGTERM) };
    let deadline = Instant::now() + wait;
    while Instant::now() < deadline {
        if !socket.exists() {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use std::os::unix::net::UnixListener;

    #[test]
    fn probe_finds_the_listening_process() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sock");
        let listener = UnixListener::bind(&path).unwrap();
        listener.set_nonblocking(true).unwrap();
        let acceptor = std::thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(5);
            while Instant::now() < deadline {
                match listener.accept() {
                    Ok(_) => break,
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    Err(_) => break,
                }
            }
        });
        // The listener runs in a thread of THIS process: the peer pid must
        // be our own pid.
        let pid = probe_listener_pid(&path).expect("probe finds the server");
        assert_eq!(pid, std::process::id());
        let _ = acceptor.join();
    }

    #[test]
    fn probe_on_missing_socket_returns_none() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(probe_listener_pid(&dir.path().join("nope.sock")), None);
    }

    #[test]
    fn probe_on_stale_socket_file_returns_none_quickly() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sock");
        std::fs::write(&path, b"stale file, not a socket").unwrap();
        let start = Instant::now();
        assert_eq!(probe_listener_pid(&path), None);
        assert!(
            start.elapsed() < Duration::from_secs(2),
            "stale probe must fail fast"
        );
    }

    #[test]
    fn terminate_and_wait_is_bounded() {
        // Terminating pid 1 (init) with SIGTERM is ignored on Linux; the
        // wait must still be bounded by the deadline.
        let start = Instant::now();
        terminate_and_wait(
            1,
            Path::new("/run/ri-cage/definitely-gone.sock"),
            Duration::from_millis(200),
        );
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "wait must be bounded"
        );
    }
}
