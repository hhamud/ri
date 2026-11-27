use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::{Duration, Instant};

use super::super::error::{PlatformError, PlatformErrorKind, Result};
use super::*;

pub(super) fn bind_loopback() -> Result<(TcpListener, String)> {
    // xAI's public client is registered for this exact loopback URL.
    // Another port never receives the redirect.
    let listener = TcpListener::bind(("127.0.0.1", PREFERRED_PORT)).map_err(|error| {
        if error.kind() == std::io::ErrorKind::AddrInUse {
            PlatformError::new(
                "xAI OAuth callback",
                PlatformErrorKind::Bind(PREFERRED_PORT),
            )
        } else {
            PlatformError::with_source(
                "xAI OAuth callback",
                PlatformErrorKind::Bind(PREFERRED_PORT),
                error,
            )
        }
    })?;
    Ok((listener, LOOPBACK_REDIRECT.to_string()))
}

/// The system browser redirects to the loopback listener. A paste is only
/// a manual stand-in for that redirect.
pub(super) fn wait_for_grant(
    listener: TcpListener,
    expected_state: &str,
    paste_rx: &Receiver<String>,
    cancel: &AtomicBool,
    timeout: Duration,
) -> Result<Grant> {
    listener.set_nonblocking(true).map_err(|source| {
        PlatformError::with_source(
            "xAI OAuth callback",
            PlatformErrorKind::ConfigureSocket,
            source,
        )
    })?;
    let deadline = Instant::now() + timeout;
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(PlatformError::new(
                "xAI OAuth callback",
                PlatformErrorKind::Cancelled,
            ));
        }
        if Instant::now() >= deadline {
            return Err(PlatformError::new(
                "xAI OAuth callback",
                PlatformErrorKind::Timeout,
            ));
        }
        match listener.accept() {
            Ok((stream, _)) => {
                if let Some(done) = handle_callback(stream, expected_state) {
                    return done;
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {}
            Err(source) => {
                return Err(PlatformError::with_source(
                    "xAI OAuth callback",
                    PlatformErrorKind::Accept,
                    source,
                ));
            }
        }
        match paste_rx.try_recv() {
            Ok(raw) => match resolve_paste(&raw, expected_state) {
                PasteResolution::ApiKey(key) => return Ok(Grant::ApiKey(key)),
                PasteResolution::Code(code) => return Ok(Grant::Code(code)),
                PasteResolution::Error(error) => {
                    return Err(PlatformError::new(
                        "xAI OAuth callback",
                        PlatformErrorKind::CallbackRejected(error),
                    ));
                }
            },
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => {}
        }
        std::thread::sleep(Duration::from_millis(30));
    }
}

/// `Ok` ends the wait. `None` keeps it open (CORS preflight, or the wrong path).
pub(super) fn handle_callback(
    mut stream: TcpStream,
    expected_state: &str,
) -> Option<Result<Grant>> {
    // The listener is nonblocking so the wait can also watch cancel and paste.
    // An accepted socket inherits that and would drop the browser request if
    // it arrives a moment after connect. Read it as a normal blocking socket.
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let mut buf = [0u8; 8192];
    let mut filled = 0;
    while filled < buf.len() {
        match stream.read(&mut buf[filled..]) {
            Ok(0) => break,
            Ok(count) => {
                filled += count;
                if buf[..filled].windows(4).any(|window| window == b"\r\n\r\n") {
                    break;
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => break,
        }
    }
    let head = String::from_utf8_lossy(&buf[..filled]);
    let mut lines = head.lines();
    let request = lines.next().unwrap_or("");
    let mut parts = request.split_whitespace();
    let method = parts.next().unwrap_or("");
    let target = parts.next().unwrap_or("/");
    let origin = head
        .lines()
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            (name.eq_ignore_ascii_case("origin")).then(|| value.trim().to_string())
        })
        .unwrap_or_default();
    if method == "OPTIONS" {
        let _ = write_response(&mut stream, 204, &origin, "");
        return None;
    }
    let url = match url::Url::parse(&format!("http://127.0.0.1{target}")) {
        Ok(url) => url,
        Err(_) => {
            let _ = write_response(&mut stream, 400, &origin, "Bad request.");
            return None;
        }
    };
    if method != "GET" || url.path() != CALLBACK_PATH {
        let _ = write_response(&mut stream, 404, &origin, "Not found.");
        return None;
    }
    let failed = url.query_pairs().any(|(key, _)| key == "error");
    let page = if failed {
        "<html><body><h1>xAI authorization failed.</h1><p>Return to RI for the error.</p></body></html>"
    } else {
        "<html><body><h1>Signed in.</h1><p>RI has the redirect. You can close this tab.</p></body></html>"
    };
    let _ = write_response(&mut stream, 200, &origin, page);
    crate::platform::focus_app();
    Some(match parse_oauth_callback(url.as_str(), expected_state) {
        Ok(code) => Ok(Grant::Code(code)),
        Err(error) => Err(error),
    })
}

pub(super) fn write_response(
    stream: &mut TcpStream,
    status: u16,
    origin: &str,
    body: &str,
) -> std::io::Result<()> {
    let reason = match status {
        200 => "OK",
        204 => "No Content",
        400 => "Bad Request",
        404 => "Not Found",
        _ => "OK",
    };
    let allow = matches!(origin, "https://accounts.x.ai" | "https://auth.x.ai");
    let mut headers = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n",
        body.len()
    );
    if allow {
        headers.push_str(&format!(
            "Access-Control-Allow-Origin: {origin}\r\nAccess-Control-Allow-Methods: GET, OPTIONS\r\nAccess-Control-Allow-Headers: Content-Type\r\nAccess-Control-Allow-Private-Network: true\r\nVary: Origin\r\n"
        ));
    }
    headers.push_str("\r\n");
    stream.write_all(headers.as_bytes())?;
    if status != 204 {
        stream.write_all(body.as_bytes())?;
    }
    Ok(())
}
