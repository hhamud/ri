//! Runs the local server inside the desktop process on its own Tokio runtime.
//!
//! Remote gateways and already-running local servers are connected to as-is.
//! An embedded server shares the app's lifetime and cannot outlive its process.

use std::net::{TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result};
use tokio::runtime::Runtime;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

const READY_TIMEOUT: Duration = Duration::from_secs(20);
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(2);

/// Split a backend URL into `host:port` for a connect probe.
fn backend_address(backend: &str) -> Option<String> {
    let url = url::Url::parse(backend.trim()).ok()?;
    let host = url.host_str()?;
    let port = url.port_or_known_default()?;
    Some(match url.host() {
        Some(url::Host::Ipv6(address)) => format!("[{address}]:{port}"),
        _ => format!("{host}:{port}"),
    })
}

pub fn is_local_backend(backend: &str) -> bool {
    match url::Url::parse(backend.trim()).ok().and_then(|url| {
        url.host_str()
            .map(|host| host.trim_matches(['[', ']']).to_ascii_lowercase())
    }) {
        Some(host) => matches!(host.as_str(), "127.0.0.1" | "localhost" | "::1" | "0.0.0.0"),
        None => false,
    }
}

pub fn port_is_open(backend: &str) -> bool {
    let Some(address) = backend_address(backend) else {
        return false;
    };
    let Ok(addresses) = address.to_socket_addrs() else {
        return false;
    };
    addresses
        .into_iter()
        .any(|socket| TcpStream::connect_timeout(&socket, Duration::from_millis(400)).is_ok())
}

/// Keep a local HTTP endpoint available for the lifetime of the desktop.
/// Existing servers remain external, but if one goes away this app can start
/// its own embedded server. Shutdown runs outside the GUI and Tokio threads.
pub struct LocalServerHost {
    stop: std::sync::mpsc::Sender<()>,
    worker: Option<std::thread::JoinHandle<()>>,
}

impl LocalServerHost {
    pub fn start(backend: &str, data_dir: &Path) -> Result<Option<Self>> {
        if !is_local_backend(backend) {
            return Ok(None);
        }
        let mut owned = LocalServer::ensure(backend, data_dir)?;
        // A pre-existing TLS server can be used, but this app cannot replace it.
        if owned.is_none() && url::Url::parse(backend)?.scheme() != "http" {
            return Ok(None);
        }
        let backend = backend.to_owned();
        let data_dir = data_dir.to_owned();
        let (stop, stopped) = std::sync::mpsc::channel();
        let worker = std::thread::Builder::new()
            .name("ri-server-host".into())
            .spawn(move || {
                loop {
                    match stopped.recv_timeout(Duration::from_millis(500)) {
                        Ok(()) | Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                    }
                    if owned.as_ref().is_some_and(|server| {
                        server.task.as_ref().is_some_and(JoinHandle::is_finished)
                    }) {
                        owned = None;
                    }
                    if owned.is_none() && !port_is_open(&backend) {
                        match LocalServer::ensure(&backend, &data_dir) {
                            Ok(server) => owned = server,
                            Err(error) => {
                                tracing::warn!("local server unavailable; will retry: {error:#}")
                            }
                        }
                    }
                }
                drop(owned);
            })
            .context("start local server lifecycle worker")?;
        Ok(Some(Self {
            stop,
            worker: Some(worker),
        }))
    }
}

impl Drop for LocalServerHost {
    fn drop(&mut self) {
        let _ = self.stop.send(());
        if let Some(worker) = self.worker.take()
            && worker.join().is_err()
        {
            tracing::error!("local server lifecycle worker panicked");
        }
    }
}

/// The server and runtime owned by this desktop instance.
pub struct LocalServer {
    runtime: Option<Runtime>,
    shutdown: Option<oneshot::Sender<()>>,
    task: Option<JoinHandle<Result<()>>>,
    pub db_path: PathBuf,
}

impl LocalServer {
    /// Start an embedded server for a free local endpoint. A remote or already
    /// listening endpoint belongs to its existing server, not to this app.
    pub fn ensure(backend: &str, data_dir: &Path) -> Result<Option<Self>> {
        if !is_local_backend(backend) {
            tracing::info!("remote backend {backend}: connecting without a local server");
            return Ok(None);
        }
        if port_is_open(backend) {
            tracing::info!("a server already answers on {backend}: using the existing server");
            return Ok(None);
        }
        let url = url::Url::parse(backend)?;
        anyhow::ensure!(
            url.scheme() == "http",
            "the embedded local server requires an http:// URL"
        );
        let port = url
            .port_or_known_default()
            .context("local backend URL has no port")?;
        let address = match url.host() {
            Some(url::Host::Ipv6(address)) => {
                format!("[{address}]:{}", port)
            }
            _ => format!("127.0.0.1:{}", port),
        };
        std::fs::create_dir_all(data_dir)
            .with_context(|| format!("create {}", data_dir.display()))?;
        let db_path = data_dir.join("ri.db");
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .thread_name("ri-local-server")
            .enable_all()
            .build()
            .context("create local server runtime")?;
        let (shutdown, task) = runtime
            .block_on(async {
                tokio::time::timeout(READY_TIMEOUT, async {
                    // Bind the configured endpoint, even when the stored standalone
                    // server address differs. The saved database setting is unchanged.
                    let listener = tokio::net::TcpListener::bind(&address)
                        .await
                        .with_context(|| format!("bind local server {address}"))?;
                    let mut config = ri_server::server::load_config(&db_path).await?;
                    config.bind_addr = listener.local_addr()?.to_string();
                    let server =
                        ri_server::Server::new_with_database(config, &db_path).await?;
                    let (shutdown, stopped) = oneshot::channel();
                    let task = tokio::spawn(async move {
                        let result = server
                            .serve_with_shutdown(listener, async {
                                let _ = stopped.await;
                            })
                            .await;
                        if let Err(error) = &result {
                            tracing::error!("local server stopped: {error:#}");
                        }
                        result
                    });
                    Ok::<_, anyhow::Error>((shutdown, task))
                })
                .await
                .context("local server startup timed out")?
            })
            .with_context(|| format!("start local server using {}", db_path.display()))?;
        tracing::info!(
            "embedded local server on {backend}, database {}",
            db_path.display()
        );
        Ok(Some(Self {
            runtime: Some(runtime),
            shutdown: Some(shutdown),
            task: Some(task),
            db_path,
        }))
    }

    pub fn stop(&mut self) {
        let Some(runtime) = self.runtime.take() else {
            return;
        };
        if let Some(shutdown) = self.shutdown.take() {
            let _ = shutdown.send(());
        }
        if let Some(mut task) = self.task.take() {
            runtime.block_on(async {
                if tokio::time::timeout(SHUTDOWN_TIMEOUT, &mut task)
                    .await
                    .is_err()
                {
                    task.abort();
                    let _ = task.await;
                }
            });
        }
        runtime.shutdown_timeout(Duration::from_secs(1));
    }
}

impl Drop for LocalServer {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};

    fn free_backend() -> String {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        format!("http://{}", listener.local_addr().unwrap())
    }

    #[test]
    fn only_loopback_backends_are_local() {
        for local in [
            "http://127.0.0.1:7360",
            "http://localhost:7360",
            "http://[::1]:7360",
            "https://127.0.0.1:7360/",
        ] {
            assert!(is_local_backend(local), "{local}");
        }
        for remote in [
            "https://gateway.example:7360",
            "http://203.0.113.10:7360",
            "not a url",
            "",
        ] {
            assert!(!is_local_backend(remote), "{remote}");
        }
    }

    #[test]
    fn address_probe_uses_the_url_port_and_defaults() {
        assert_eq!(
            backend_address("http://127.0.0.1:7360").as_deref(),
            Some("127.0.0.1:7360")
        );
        assert_eq!(
            backend_address("http://127.0.0.1").as_deref(),
            Some("127.0.0.1:80")
        );
        assert_eq!(
            backend_address("https://gateway.example").as_deref(),
            Some("gateway.example:443")
        );
        assert!(backend_address("not a url").is_none());
    }

    #[test]
    fn remote_and_existing_local_servers_are_not_owned() {
        if !crate::test_support::require_loopback("remote_and_existing_local_servers_are_not_owned")
        {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().join("unused");
        assert!(
            LocalServer::ensure("https://gateway.example:7360", &data_dir)
                .unwrap()
                .is_none()
        );
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let backend = format!("http://{}", listener.local_addr().unwrap());
        assert!(LocalServer::ensure(&backend, &data_dir).unwrap().is_none());
        assert!(port_is_open(&backend));
        assert!(!data_dir.exists());
    }

    #[test]
    fn local_host_takes_over_when_an_existing_server_stops() {
        if !crate::test_support::require_loopback(
            "local_host_takes_over_when_an_existing_server_stops",
        ) {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().join("data");
        let existing = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let backend = format!("http://{}", existing.local_addr().unwrap());
        let host = LocalServerHost::start(&backend, &data_dir)
            .unwrap()
            .unwrap();
        assert!(
            !data_dir.exists(),
            "using an existing server must not open our database"
        );
        drop(existing);
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !data_dir.join("ri.db").is_file() || !port_is_open(&backend) {
            assert!(
                std::time::Instant::now() < deadline,
                "the app must replace a stopped local server"
            );
            std::thread::sleep(Duration::from_millis(25));
        }
        drop(host);
        assert!(
            !port_is_open(&backend),
            "the replacement still belongs to the app"
        );
    }

    #[test]
    fn remote_host_has_no_local_server_lifecycle() {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().join("unused");
        assert!(
            LocalServerHost::start("https://gateway.example", &data_dir)
                .unwrap()
                .is_none()
        );
        assert!(!data_dir.exists());
    }

    #[test]
    fn embedded_server_serves_http_and_stops_with_its_owner() {
        if !crate::test_support::require_loopback(
            "embedded_server_serves_http_and_stops_with_its_owner",
        ) {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let backend = free_backend();
        let server = LocalServer::ensure(&backend, dir.path()).unwrap().unwrap();
        assert_eq!(server.db_path, dir.path().join("ri.db"));
        assert!(server.db_path.is_file());
        let saved_config = server
            .runtime
            .as_ref()
            .unwrap()
            .block_on(ri_server::server::load_config(&server.db_path))
            .unwrap();
        assert_eq!(saved_config.bind_addr, "127.0.0.1:7360");
        let mut stream = TcpStream::connect(backend_address(&backend).unwrap()).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        stream
            .write_all(b"GET /missing HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
            .unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
        assert!(response.starts_with("HTTP/1.1 404"), "{response}");
        drop(server);
        assert!(!port_is_open(&backend));
        // The same database and endpoint can be reused after quitting.
        let mut restarted = LocalServer::ensure(&backend, dir.path()).unwrap().unwrap();
        restarted.stop();
        restarted.stop();
        assert!(!port_is_open(&backend));
    }

    #[test]
    fn invalid_database_is_reported_and_releases_the_port() {
        if !crate::test_support::require_loopback(
            "invalid_database_is_reported_and_releases_the_port",
        ) {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("ri.db"), b"not a sqlite database").unwrap();
        let backend = free_backend();
        let result = LocalServer::ensure(&backend, dir.path());
        assert!(result.is_err());
        assert!(!port_is_open(&backend));
    }

    #[test]
    fn a_free_https_endpoint_requires_an_external_tls_server() {
        if !crate::test_support::require_loopback(
            "a_free_https_endpoint_requires_an_external_tls_server",
        ) {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let backend = free_backend().replace("http:", "https:");
        let result = LocalServer::ensure(&backend, dir.path());
        assert!(result.err().unwrap().to_string().contains("http://"));
        assert!(!dir.path().join("ri.db").exists());
    }
}
