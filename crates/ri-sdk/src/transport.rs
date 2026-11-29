//! Shared HTTP transport policy for provider (LLM) connections.
//!
//! Providers retire idle keep-alive connections on their own schedule. When a
//! request is then written onto such an already-dead socket, the write fails
//! and `reqwest` reports it as a request error:
//!
//! ```text
//! error sending request for url (https://api.deepseek.com/chat/completions):
//! connection error: stream closed because of a broken pipe
//! ```
//!
//! That text comes from `h2`, which maps `recv_eof` on a socket the peer closed
//! to `BrokenPipe`. Neither `hyper`'s pool nor `reqwest` notices in time: a
//! pooled HTTP/2 connection counts as open while its dispatch queue is ready
//! (`PoolClient::is_open`), and `reqwest`'s own retry classification only covers
//! `GOAWAY(NO_ERROR)` and `REFUSED_STREAM`. So the stale socket is handed out,
//! the request dies, and the failure reaches the turn instead of a retry.
//!
//! Every client that talks to a provider therefore builds its transport here:
//!
//! * `pool_max_idle_per_host(0)` keeps no idle connection in the pool, so a
//!   socket the provider has already torn down can never be checked out and
//!   written to;
//! * TCP keep-alives and HTTP/2 PINGs (also while no stream is open) keep long
//!   streaming responses warm and turn a silently dropped peer into a prompt
//!   error instead of a stall.
//!
//! A connection is still reused while it is in use: concurrent requests against
//! one client and HTTP/2 multiplexing are unaffected. Only *idle* parking is
//! disabled, and `ri-engine`'s bounded connection retry re-sends a request that
//! lost its socket, on a fresh connection. The price is one connection setup per
//! provider request, which is negligible against a streamed completion and is
//! the difference between a failed turn and a completed one.

use std::time::Duration;

/// Idle provider connections are never parked in the pool.
pub const MAX_IDLE_CONNECTIONS_PER_HOST: usize = 0;

/// `SO_KEEPALIVE` probe interval for provider sockets.
pub const TCP_KEEPALIVE: Duration = Duration::from_secs(60);

/// HTTP/2 PING interval, including while no stream is open.
pub const HTTP2_KEEP_ALIVE_INTERVAL: Duration = Duration::from_secs(30);

/// A PING not acknowledged this fast is treated as a dead connection.
pub const HTTP2_KEEP_ALIVE_TIMEOUT: Duration = Duration::from_secs(20);

/// Apply the provider transport policy to an otherwise configured builder.
pub fn provider_transport(builder: reqwest::ClientBuilder) -> reqwest::ClientBuilder {
    builder
        .pool_max_idle_per_host(MAX_IDLE_CONNECTIONS_PER_HOST)
        .tcp_keepalive(TCP_KEEPALIVE)
        .http2_keep_alive_interval(HTTP2_KEEP_ALIVE_INTERVAL)
        .http2_keep_alive_timeout(HTTP2_KEEP_ALIVE_TIMEOUT)
        .http2_keep_alive_while_idle(true)
}

/// Builder for a provider client; `timeout` bounds a whole exchange.
pub fn provider_client(timeout: Duration) -> reqwest::ClientBuilder {
    provider_transport(reqwest::Client::builder().timeout(timeout))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// Mock provider: one response per connection, socket kept alive briefly and
    /// then retired the way a provider retires its keep-alive connections.
    async fn spawn_provider() -> Option<(String, Arc<AtomicUsize>)> {
        let listener = match tokio::net::TcpListener::bind("127.0.0.1:0").await {
            Ok(listener) => listener,
            Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => {
                eprintln!("skipping transport policy test: loopback denied");
                return None;
            }
            Err(error) => panic!("bind loopback: {error}"),
        };
        let url = format!("http://{}/chat/completions", listener.local_addr().unwrap());
        let connections = Arc::new(AtomicUsize::new(0));
        let accepted = connections.clone();
        tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                accepted.fetch_add(1, Ordering::SeqCst);
                tokio::spawn(async move {
                    let mut bytes = [0; 4096];
                    if socket.read(&mut bytes).await.unwrap_or(0) == 0 {
                        return;
                    }
                    // No `connection: close`: the socket stays keep-alive until
                    // the provider decides it has been idle long enough.
                    let _ = socket
                        .write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\n\r\nok")
                        .await;
                    let _ = socket.flush().await;
                    tokio::time::sleep(Duration::from_millis(20)).await;
                    let _ = socket.shutdown().await;
                });
            }
        });
        Some((url, connections))
    }

    #[tokio::test]
    async fn provider_client_never_parks_an_idle_connection() {
        let Some((url, connections)) = spawn_provider().await else {
            return;
        };
        let client = provider_client(Duration::from_secs(10))
            .no_proxy()
            .build()
            .unwrap();
        // Back-to-back requests: a pooled client would answer both over the one
        // keep-alive socket, which is exactly the socket a provider may have
        // already torn down.
        for _ in 0..2 {
            let response = client.post(&url).body("{}").send().await.unwrap();
            assert_eq!(response.status(), reqwest::StatusCode::OK);
            assert_eq!(response.text().await.unwrap(), "ok");
        }
        assert_eq!(
            connections.load(Ordering::SeqCst),
            2,
            "an idle provider connection was reused"
        );
    }

    #[tokio::test]
    async fn provider_client_survives_a_retired_idle_connection() {
        let Some((url, connections)) = spawn_provider().await else {
            return;
        };
        let client = provider_client(Duration::from_secs(10))
            .no_proxy()
            .build()
            .unwrap();
        let first = client.post(&url).body("{}").send().await.unwrap();
        assert_eq!(first.text().await.unwrap(), "ok");
        // Outlive the socket the provider retires after its idle window.
        tokio::time::sleep(Duration::from_millis(100)).await;
        let second = client.post(&url).body("{}").send().await.unwrap();
        assert_eq!(second.status(), reqwest::StatusCode::OK);
        assert_eq!(second.text().await.unwrap(), "ok");
        assert_eq!(connections.load(Ordering::SeqCst), 2);
    }
}
