//! Retry replayable provider requests and interrupted model streams.
use anyhow::Result;
use ri_sdk::{engine_event::EngineEvent, protocol::ConnectionRetryStatus};
use std::time::Duration;
use tokio::sync::mpsc::UnboundedSender;
use tokio_util::sync::CancellationToken;

pub const MAX_ATTEMPTS: u32 = 4;

pub fn retryable_status(status: reqwest::StatusCode) -> bool {
    matches!(status.as_u16(), 408 | 429 | 500 | 502 | 503 | 504)
}

pub fn retry_delay(attempt: u32, response: Option<&reqwest::Response>) -> Duration {
    let seconds = response
        .and_then(|r| r.headers().get(reqwest::header::RETRY_AFTER))
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(1 << (attempt - 1));
    Duration::from_secs(seconds.clamp(1, 30))
}

/// Messages the transport layer uses for a socket that was already dead when
/// the request was written to it. `h2` words these in its stream state machine
/// ("stream closed because of a broken pipe"), `hyper` wraps them, and `reqwest`
/// renders them behind "error sending request for url (...)" without exposing a
/// typed cause, so the chain is also matched by name. Lowercase.
const DEAD_CONNECTION_MARKERS: [&str; 5] = [
    "broken pipe",
    "connection reset",
    "connection aborted",
    "unexpected end of file",
    "before message completed",
];

fn is_dead_socket_kind(kind: std::io::ErrorKind) -> bool {
    matches!(
        kind,
        std::io::ErrorKind::BrokenPipe
            | std::io::ErrorKind::ConnectionReset
            | std::io::ErrorKind::ConnectionAborted
            | std::io::ErrorKind::UnexpectedEof
    )
}

/// The cause when the connection died underneath a request that never reached
/// the provider: broken pipe, connection reset, or an aborted sent body.
///
/// A request that lost its socket was not processed, so it is safe to replay.
pub fn dead_connection_cause(error: &(dyn std::error::Error + 'static)) -> Option<String> {
    let mut link = Some(error);
    while let Some(current) = link {
        if let Some(io) = current.downcast_ref::<std::io::Error>() {
            if is_dead_socket_kind(io.kind()) {
                return Some(io.kind().to_string());
            }
        }
        let message = current.to_string().to_ascii_lowercase();
        if let Some(marker) = DEAD_CONNECTION_MARKERS
            .iter()
            .find(|marker| message.contains(**marker))
        {
            return Some((*marker).to_string());
        }
        link = current.source();
    }
    None
}

/// Reason to retry a request that produced no response, or `None` when the
/// failure is final (a malformed request, a body that started streaming, TLS).
pub fn transport_retry_reason(error: &reqwest::Error) -> Option<String> {
    if error.is_timeout() {
        return Some("Connection timed out".to_string());
    }
    // Only a request that never got a response can be replayed. Anything else
    // (body, decode, redirect, builder) is final, whatever its wording.
    if !error.is_request() && !error.is_connect() {
        return None;
    }
    if let Some(cause) = dead_connection_cause(error) {
        return Some(format!("Provider closed the connection ({cause})"));
    }
    Some(if error.is_connect() {
        "Connection failed".to_string()
    } else {
        // A truncated response head or a cancelled send: no output reached the
        // turn, so replaying is still safe.
        "Request failed before a response arrived".to_string()
    })
}

/// Retry request setup. The prompt loop separately retries interrupted bodies.
/// The remote provider may already have accepted a request when transport fails.
pub async fn send(
    request: reqwest::RequestBuilder,
    events: &UnboundedSender<EngineEvent>,
    cancel: &CancellationToken,
) -> Result<reqwest::Response> {
    let mut retrying = false;
    let result = async {
        for attempt in 1..=MAX_ATTEMPTS {
            let next = request
                .try_clone()
                .ok_or_else(|| anyhow::anyhow!("Provider request is not replayable"))?;
            let result = tokio::select! {
                biased;
                _ = cancel.cancelled() => return Err(cancelled(events)),
                result = next.send() => result,
            };
            let reason = match &result {
                Ok(response) if retryable_status(response.status()) => Some(format!(
                    "Provider temporarily unavailable (HTTP {})",
                    response.status().as_u16()
                )),
                Ok(_) => None,
                Err(error) => transport_retry_reason(error),
            };
            let Some(reason) = reason else {
                return result.map_err(Into::into);
            };
            if attempt == MAX_ATTEMPTS {
                // Preserve HTTP responses for the existing sanitized provider error path.
                return result.map_err(Into::into);
            }
            let delay = retry_delay(attempt, result.as_ref().ok());
            // Release failed responses/connections before backing off.
            drop(result);
            retrying = true;
            log::warn!(
                "{reason}; retrying provider request ({}/{MAX_ATTEMPTS})",
                attempt + 1
            );
            let _ = events.send(EngineEvent::ConnectionRetry {
                status: Some(ConnectionRetryStatus {
                    attempt: attempt + 1,
                    max_attempts: MAX_ATTEMPTS,
                    delay_ms: delay.as_millis() as u64,
                    reason,
                }),
            });
            tokio::select! {
                biased;
                _ = cancel.cancelled() => return Err(cancelled(events)),
                _ = tokio::time::sleep(delay) => {}
            }
        }
        unreachable!("bounded attempt loop always returns")
    }
    .await;
    if retrying {
        let _ = events.send(EngineEvent::ConnectionRetry { status: None });
    }
    result
}

/// Only transport/truncation errors are transient, not oversized or invalid data.
pub fn retryable_stream_error(error: &anyhow::Error) -> bool {
    use ri_sdk::api::sse::SseError;
    match error.downcast_ref::<SseError>() {
        Some(SseError::TruncatedEvent) => true,
        Some(SseError::Framing(tokio_util::codec::LinesCodecError::Io(error))) => {
            error.kind() != std::io::ErrorKind::InvalidData
        }
        _ => false,
    }
}

pub async fn wait_for_stream_retry(
    failed_attempt: u32,
    events: &UnboundedSender<EngineEvent>,
    cancel: &CancellationToken,
) -> Result<()> {
    let delay = retry_delay(failed_attempt, None);
    let _ = events.send(EngineEvent::StreamReset);
    let _ = events.send(EngineEvent::ConnectionRetry {
        status: Some(ConnectionRetryStatus {
            attempt: failed_attempt + 1,
            max_attempts: MAX_ATTEMPTS,
            delay_ms: delay.as_millis() as u64,
            reason: "Provider stream interrupted; reconnecting".to_string(),
        }),
    });
    let result = tokio::select! {
        biased;
        _ = cancel.cancelled() => Err(cancelled(events)),
        _ = tokio::time::sleep(delay) => Ok(()),
    };
    let _ = events.send(EngineEvent::ConnectionRetry { status: None });
    result
}

pub fn cancelled(events: &UnboundedSender<EngineEvent>) -> anyhow::Error {
    let _ = events.send(EngineEvent::InteractionInterrupted);
    anyhow::anyhow!("Prompt cancelled by user during provider request")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_transient_http_errors_are_retried() {
        for code in [408, 429, 500, 502, 503, 504] {
            assert!(retryable_status(
                reqwest::StatusCode::from_u16(code).unwrap()
            ));
        }
        for code in [200, 400, 401, 403, 404, 422, 501] {
            assert!(!retryable_status(
                reqwest::StatusCode::from_u16(code).unwrap()
            ));
        }
        assert_eq!(retry_delay(1, None), Duration::from_secs(1));
        assert_eq!(retry_delay(3, None), Duration::from_secs(4));
    }

    /// An error chain shaped like the one `reqwest` hands to the engine: the
    /// outer link is the rendered request URL, the causes carry the transport.
    struct ChainError {
        message: &'static str,
        cause: Option<Box<dyn std::error::Error + 'static>>,
    }

    impl std::fmt::Debug for ChainError {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str(self.message)
        }
    }

    impl std::fmt::Display for ChainError {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str(self.message)
        }
    }

    impl std::error::Error for ChainError {
        fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
            self.cause
                .as_ref()
                .map(|cause| &**cause as &(dyn std::error::Error + 'static))
        }
    }

    fn request_error(cause: Box<dyn std::error::Error + 'static>) -> ChainError {
        ChainError {
            message: "error sending request for url (https://api.deepseek.com/chat/completions)",
            cause: Some(cause),
        }
    }

    /// The reported failure: the provider closed the pooled keep-alive socket
    /// and `h2` failed the request with a broken pipe. It must stay retryable.
    #[test]
    fn classifies_a_provider_that_closed_the_connection() {
        let broken_pipe = request_error(Box::new(ChainError {
            message: "connection error: stream closed because of a broken pipe",
            cause: None,
        }));
        assert_eq!(
            dead_connection_cause(&broken_pipe).as_deref(),
            Some("broken pipe")
        );

        let reset = request_error(Box::new(ChainError {
            message: "connection error: connection reset by peer",
            cause: None,
        }));
        assert_eq!(
            dead_connection_cause(&reset).as_deref(),
            Some("connection reset")
        );

        // `hyper` reports a socket closed before the response head as an
        // incomplete message rather than a named io error.
        let incomplete = request_error(Box::new(ChainError {
            message: "connection closed before message completed",
            cause: None,
        }));
        assert_eq!(
            dead_connection_cause(&incomplete).as_deref(),
            Some("before message completed")
        );
    }

    #[test]
    fn classifies_dead_socket_io_errors_without_a_named_cause() {
        let error = request_error(Box::new(std::io::Error::new(
            std::io::ErrorKind::BrokenPipe,
            "write failed",
        )));
        assert_eq!(
            dead_connection_cause(&error).as_deref(),
            Some("broken pipe")
        );
    }

    #[test]
    fn leaves_permanent_failures_unclassified() {
        let invalid = ChainError {
            message: "builder error: relative URL without a base",
            cause: None,
        };
        assert!(dead_connection_cause(&invalid).is_none());
    }

    #[test]
    fn classifies_stream_transport_errors_without_retrying_invalid_data() {
        use ri_sdk::api::sse::SseError;
        for kind in [
            std::io::ErrorKind::ConnectionReset,
            std::io::ErrorKind::TimedOut,
            std::io::ErrorKind::Other,
        ] {
            let error = SseError::Framing(std::io::Error::new(kind, "body read failed").into());
            assert!(retryable_stream_error(&error.into()));
        }
        assert!(retryable_stream_error(&SseError::TruncatedEvent.into()));
        assert!(!retryable_stream_error(&SseError::EventTooLarge.into()));
        let invalid = SseError::Framing(
            std::io::Error::new(std::io::ErrorKind::InvalidData, "invalid UTF-8").into(),
        );
        assert!(!retryable_stream_error(&invalid.into()));
    }

    #[tokio::test]
    async fn sse_body_read_failure_reaches_the_retry_classifier() {
        use futures::StreamExt;
        // Same wrapping used for reqwest body errors in the prompt loop.
        let input = futures::stream::iter([
            Ok::<_, std::io::Error>(&b"data: partial"[..]),
            Err(std::io::Error::other("request or response body error: stream error received: unexpected internal error encountered")),
        ]);
        let reader = tokio_util::io::StreamReader::new(input);
        let events = ri_sdk::api::sse::decode(reader);
        futures::pin_mut!(events);
        let error = events.next().await.unwrap().unwrap_err();
        assert!(error.to_string().starts_with("invalid SSE framing:"));
        assert!(retryable_stream_error(&error.into()));
        assert!(events.next().await.is_none());
    }

    #[tokio::test]
    async fn cancellation_interrupts_stream_retry_backoff_and_clears_status() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let cancel = CancellationToken::new();
        let token = cancel.clone();
        let task = tokio::spawn(async move { wait_for_stream_retry(1, &tx, &token).await });
        assert!(matches!(rx.recv().await.unwrap(), EngineEvent::StreamReset));
        assert!(matches!(
            rx.recv().await.unwrap(),
            EngineEvent::ConnectionRetry { status: Some(_) }
        ));
        cancel.cancel();
        assert!(task
            .await
            .unwrap()
            .unwrap_err()
            .to_string()
            .contains("cancelled"));
        assert!(matches!(
            rx.recv().await.unwrap(),
            EngineEvent::InteractionInterrupted
        ));
        assert!(matches!(
            rx.recv().await.unwrap(),
            EngineEvent::ConnectionRetry { status: None }
        ));
    }

    async fn server(
        replies: Vec<&'static str>,
    ) -> Option<(String, std::sync::Arc<std::sync::atomic::AtomicUsize>)> {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = match tokio::net::TcpListener::bind("127.0.0.1:0").await {
            Ok(listener) => listener,
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
                eprintln!("skipping connection retry integration test: loopback denied");
                return None;
            }
            Err(e) => panic!("bind loopback: {e}"),
        };
        let url = format!("http://{}/responses", listener.local_addr().unwrap());
        let count = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let requests = count.clone();
        tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let mut bytes = [0; 8192];
                if socket.read(&mut bytes).await.unwrap_or(0) == 0 {
                    continue;
                }
                let request_line = String::from_utf8_lossy(
                    &bytes[..bytes.iter().position(|b| *b == b'\r').unwrap_or(0)],
                )
                .to_string();
                // Count provider posts only: the environment probes open ports
                // with HEAD /, and that is not a retry.
                if !request_line.starts_with("POST ") {
                    let _ = socket
                        .write_all(b"HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nconnection: close\r\n\r\n")
                        .await;
                    let _ = socket.shutdown().await;
                    continue;
                }
                let index = requests.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let reply = replies[index.min(replies.len() - 1)];
                let _ = socket.write_all(reply.as_bytes()).await;
                let _ = socket.shutdown().await;
            }
        });
        Some((url, count))
    }

    fn request(url: &str) -> reqwest::RequestBuilder {
        #[derive(serde::Serialize)]
        struct TestPrompt {
            prompt: &'static str,
        }
        reqwest::Client::builder()
            .no_proxy()
            .build()
            .unwrap()
            .post(url)
            .json(&TestPrompt { prompt: "test" })
    }

    const OK: &str = "HTTP/1.1 200 OK\r\ncontent-length: 2\r\nconnection: close\r\n\r\nok";
    const BUSY: &str =
        "HTTP/1.1 503 Service Unavailable\r\ncontent-length: 0\r\nconnection: close\r\n\r\n";

    #[tokio::test]
    async fn connection_retry_recovers_from_transport_failure() {
        let Some((url, count)) = server(vec!["", OK]).await else {
            return;
        };
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let response = send(request(&url), &tx, &CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(response.text().await.unwrap(), "ok");
        assert_eq!(count.load(std::sync::atomic::Ordering::SeqCst), 2);
        let status = match rx.try_recv().unwrap() {
            EngineEvent::ConnectionRetry {
                status: Some(status),
            } => status,
            other => panic!("unexpected event: {other:?}"),
        };
        assert_eq!(status.attempt, 2);
        assert_eq!(status.max_attempts, 4);
        assert_eq!(status.delay_ms, 1000);
        // The dead-connection classifier, not the generic fallback, described
        // the failure: the server accepted the request and closed without a
        // response head.
        assert!(
            status.reason.starts_with("Provider closed the connection"),
            "unexpected retry reason: {}",
            status.reason
        );
        assert!(matches!(
            rx.try_recv().unwrap(),
            EngineEvent::ConnectionRetry { status: None }
        ));
        assert!(rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn connection_retry_exhausts_at_four_attempts() {
        let Some((url, count)) = server(vec![BUSY]).await else {
            return;
        };
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let response = send(request(&url), &tx, &CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(response.status(), reqwest::StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(count.load(std::sync::atomic::Ordering::SeqCst), 4);
        for expected in 2..=4 {
            assert!(
                matches!(rx.try_recv().unwrap(), EngineEvent::ConnectionRetry { status: Some(status) } if status.attempt == expected)
            );
        }
        assert!(matches!(
            rx.try_recv().unwrap(),
            EngineEvent::ConnectionRetry { status: None }
        ));
    }

    #[tokio::test]
    async fn connection_retry_does_not_retry_auth_errors() {
        let Some((url, count)) = server(vec![
            "HTTP/1.1 401 Unauthorized\r\ncontent-length: 0\r\n\r\n",
        ])
        .await
        else {
            return;
        };
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let response = send(request(&url), &tx, &CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(response.status(), reqwest::StatusCode::UNAUTHORIZED);
        assert_eq!(count.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert!(rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn connection_retry_cancellation_interrupts_backoff() {
        let Some((url, count)) = server(vec![BUSY]).await else {
            return;
        };
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let cancel = CancellationToken::new();
        let stop = cancel.clone();
        let task = tokio::spawn(async move { send(request(&url), &tx, &cancel).await });
        assert!(matches!(
            rx.recv().await.unwrap(),
            EngineEvent::ConnectionRetry { status: Some(_) }
        ));
        stop.cancel();
        let result = tokio::time::timeout(Duration::from_millis(500), task)
            .await
            .unwrap()
            .unwrap();
        assert!(result.unwrap_err().to_string().contains("cancelled"));
        assert_eq!(count.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert!(matches!(
            rx.recv().await.unwrap(),
            EngineEvent::InteractionInterrupted
        ));
        assert!(matches!(
            rx.recv().await.unwrap(),
            EngineEvent::ConnectionRetry { status: None }
        ));
    }

    #[tokio::test]
    async fn connection_retry_never_replays_a_started_body() {
        let Some((url, count)) = server(vec![
            "HTTP/1.1 200 OK\r\ncontent-length: 100\r\n\r\npartial",
        ])
        .await
        else {
            return;
        };
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let response = send(request(&url), &tx, &CancellationToken::new())
            .await
            .unwrap();
        assert!(response.text().await.is_err());
        assert_eq!(count.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert!(rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn connection_retry_respects_bounded_retry_after() {
        let Some((url, _)) = server(vec![
            "HTTP/1.1 429 Too Many Requests\r\nretry-after: 999\r\ncontent-length: 0\r\n\r\n",
        ])
        .await
        else {
            return;
        };
        let response = request(&url).send().await.unwrap();
        assert_eq!(retry_delay(1, Some(&response)), Duration::from_secs(30));
    }
    #[tokio::test]
    async fn connection_retry_already_cancelled_never_sends() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let cancel = CancellationToken::new();
        cancel.cancel();
        let error = send(request("http://127.0.0.1:1/responses"), &tx, &cancel)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("cancelled"));
        assert!(matches!(
            rx.try_recv().unwrap(),
            EngineEvent::InteractionInterrupted
        ));
        assert!(rx.try_recv().is_err());
    }
}
