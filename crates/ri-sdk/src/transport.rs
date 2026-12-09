use std::time::Duration;

pub const MAX_IDLE_CONNECTIONS_PER_HOST: usize = 0;

pub const TCP_KEEPALIVE: Duration = Duration::from_secs(60);

pub const HTTP2_KEEP_ALIVE_INTERVAL: Duration = Duration::from_secs(30);

pub const HTTP2_KEEP_ALIVE_TIMEOUT: Duration = Duration::from_secs(20);

pub fn provider_transport(builder: reqwest::ClientBuilder) -> reqwest::ClientBuilder {
    builder
        .pool_max_idle_per_host(MAX_IDLE_CONNECTIONS_PER_HOST)
        .tcp_keepalive(TCP_KEEPALIVE)
        .http2_keep_alive_interval(HTTP2_KEEP_ALIVE_INTERVAL)
        .http2_keep_alive_timeout(HTTP2_KEEP_ALIVE_TIMEOUT)
        .http2_keep_alive_while_idle(true)
}

pub fn provider_client(timeout: Duration) -> reqwest::ClientBuilder {
    provider_transport(reqwest::Client::builder().timeout(timeout))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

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
        tokio::time::sleep(Duration::from_millis(100)).await;
        let second = client.post(&url).body("{}").send().await.unwrap();
        assert_eq!(second.status(), reqwest::StatusCode::OK);
        assert_eq!(second.text().await.unwrap(), "ok");
        assert_eq!(connections.load(Ordering::SeqCst), 2);
    }
}
