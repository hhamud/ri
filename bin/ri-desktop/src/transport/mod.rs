//! WebSocket transport wrapping `ri-sdk::Client` on a dedicated Tokio runtime.
//!
//! Events are delivered in order over `async_channel`. The GPUI UI thread
//! consumes them and applies `handle_server_message` + `apply_action`.

use std::collections::VecDeque;
use std::sync::OnceLock;
#[cfg(test)]
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_channel::{Receiver, Sender};
use ri_sdk::client::rpc::{AppChannel, AppEvent, Config as RpcConfig};
use ri_sdk::protocol::{ClientMessage, ServerMessage};

use crate::platform::config::{BootstrapConfig, resolved_backend};
use crate::platform::credentials::CredentialStore;
use crate::state::ConnectionStatus;

/// Process-wide multi-thread work-stealing Tokio runtime shared by WebSocket
/// transport, HTTP requests, and heavy background jobs (diff parsing, Markdown
/// pre-warming, file ingestion) so we never spawn throwaway OS threads or
/// per-request `new_current_thread` runtimes.
pub fn shared_tokio_handle() -> &'static tokio::runtime::Handle {
    static RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RUNTIME
        .get_or_init(|| {
            tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .thread_name("ri-tokio")
                .build()
                .expect("shared tokio runtime")
        })
        .handle()
}

/// Process-wide HTTP client reusing TLS sessions and keep-alive connections
/// across file previews and downloads.
pub fn shared_http_client() -> &'static reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT.get_or_init(reqwest::Client::new)
}

#[derive(Debug, Clone)]
pub enum TransportEvent {
    Status(ConnectionStatus),
    /// Boxed: `ServerMessage` is large, and every event is cloned per delivery.
    Message(Box<ServerMessage>),
    Error(String),
}

impl TransportEvent {
    /// Delivery-shaped constructor so callers need not box by hand.
    pub fn message(message: ServerMessage) -> Self {
        Self::Message(Box::new(message))
    }
}

#[derive(Clone)]
pub struct TransportHandle {
    commands: Sender<TransportCommand>,
    pub events: Receiver<TransportEvent>,
    /// Test transport records `send` on this thread. Production leaves it off.
    #[cfg(test)]
    recorded: Arc<Mutex<Vec<ClientMessage>>>,
    #[cfg(test)]
    scripted: bool,
}

enum TransportCommand {
    Configure(BootstrapConfig),
    Connect { session_id: Option<String> },
    Disconnect,
    Send(ClientMessage),
}

impl TransportHandle {
    pub fn start(bootstrap: BootstrapConfig, creds: CredentialStore) -> Self {
        let (cmd_tx, cmd_rx) = async_channel::unbounded();
        let (ev_tx, ev_rx) = async_channel::unbounded();
        shared_tokio_handle().spawn(run_loop(bootstrap, creds, cmd_rx, ev_tx));
        Self {
            commands: cmd_tx,
            events: ev_rx,
            #[cfg(test)]
            recorded: Arc::new(Mutex::new(Vec::new())),
            #[cfg(test)]
            scripted: false,
        }
    }

    /// In-memory transport. `send` is recorded immediately and no socket is opened.
    /// Events are injected through the returned sender into the app event pump.
    #[cfg(test)]
    pub fn scripted() -> (Self, Sender<TransportEvent>) {
        let (ev_tx, ev_rx) = async_channel::unbounded();
        let (cmd_tx, _cmd_rx) = async_channel::unbounded();
        (
            Self {
                commands: cmd_tx,
                events: ev_rx,
                recorded: Arc::new(Mutex::new(Vec::new())),
                scripted: true,
            },
            ev_tx,
        )
    }

    #[cfg(test)]
    pub fn take_recorded(&self) -> Vec<ClientMessage> {
        std::mem::take(&mut *self.recorded.lock().expect("recorded messages"))
    }

    pub fn configure(&self, config: BootstrapConfig) {
        let _ = self.commands.try_send(TransportCommand::Configure(config));
    }

    pub fn connect(&self, session_id: Option<String>) {
        let _ = self
            .commands
            .try_send(TransportCommand::Connect { session_id });
    }

    pub fn disconnect(&self) {
        let _ = self.commands.try_send(TransportCommand::Disconnect);
    }

    pub fn send(&self, msg: ClientMessage) {
        #[cfg(test)]
        if self.scripted {
            self.recorded
                .lock()
                .expect("recorded messages")
                .push(msg.clone());
        }
        let _ = self.commands.try_send(TransportCommand::Send(msg));
    }
}

fn rpc_url(backend: &str, token: &str) -> String {
    let ws = backend
        .replacen("http://", "ws://", 1)
        .replacen("https://", "wss://", 1);
    let mut url = format!("{ws}/v2/rpc");
    if !token.is_empty() {
        let enc = percent_encoding::utf8_percent_encode(token, percent_encoding::NON_ALPHANUMERIC);
        url.push_str(&format!("?token={enc}"));
    }
    url
}

fn is_coalesceable_refresh(msg: &ClientMessage) -> bool {
    matches!(
        msg,
        ClientMessage::Ping
            | ClientMessage::GetSessions
            | ClientMessage::GetModels
            | ClientMessage::GetProviders
            | ClientMessage::GetServerConfig
            | ClientMessage::GetNetPosture
            | ClientMessage::GetCageSettings
            | ClientMessage::GetLimits
            | ClientMessage::GetUsage
            | ClientMessage::GetBalance
            | ClientMessage::GetTools
    )
}

fn enqueue_pending(pending: &mut VecDeque<ClientMessage>, msg: ClientMessage) {
    if is_coalesceable_refresh(&msg) {
        // Keep only the latest copy at the back so read-after-write ordering
        // across any intervening mutation is preserved without piling up
        // redundant refreshes under backpressure.
        let kind = std::mem::discriminant(&msg);
        pending.retain(|queued| std::mem::discriminant(queued) != kind);
    }
    pending.push_back(msg);
}

async fn run_loop(
    mut bootstrap: BootstrapConfig,
    mut creds: CredentialStore,
    commands: Receiver<TransportCommand>,
    events: Sender<TransportEvent>,
) {
    let mut client: Option<AppChannel> = None;
    let mut pending_sends: VecDeque<ClientMessage> = VecDeque::new();
    let mut attach_session: Option<String> = None;
    let mut connecting = false;
    let mut retry_at = tokio::time::Instant::now();

    /// Drop the connection. Queued commands belong to it and are never
    /// replayed on the next one.
    fn detach(client: &mut Option<AppChannel>, pending_sends: &mut VecDeque<ClientMessage>) {
        *client = None;
        pending_sends.clear();
    }

    loop {
        let reserve_fut = client
            .as_ref()
            .zip(pending_sends.front())
            .map(|(channel, next)| channel.reserve(next));
        let has_pending = reserve_fut.is_some();

        tokio::select! {
            biased;
            cmd = commands.recv() => {
                match cmd {
                    Ok(TransportCommand::Configure(config)) => {
                        creds = CredentialStore::for_backend(&resolved_backend(&config));
                        bootstrap = config;
                        detach(&mut client, &mut pending_sends);
                        connecting = false;
                    }
                    Ok(TransportCommand::Connect { session_id }) => {
                        attach_session = session_id;
                        detach(&mut client, &mut pending_sends);
                        connecting = true;
                        retry_at = tokio::time::Instant::now();
                    }
                    Ok(TransportCommand::Disconnect) => {
                        detach(&mut client, &mut pending_sends);
                        connecting = false;
                        let _ = events.send(TransportEvent::Status(ConnectionStatus::Disconnected)).await;
                    }
                    Ok(TransportCommand::Send(msg)) => {
                        if client.is_some() {
                            enqueue_pending(&mut pending_sends, msg);
                        }
                    }
                    Err(_) => break,
                }
            }
            result = async {
                tokio::time::sleep_until(retry_at).await;
                let _ = events.send(TransportEvent::Status(ConnectionStatus::Connecting)).await;
                connect_once(&bootstrap, &creds).await
            }, if connecting => {
                match result {
                    Ok(new_client) => {
                        // The attach is queued first, so every command the UI
                        // sends afterwards is ordered behind it.
                        pending_sends.clear();
                        if let Some(session_id) = attach_session.clone() {
                            pending_sends.push_back(ClientMessage::AttachSession {
                                session_id: Some(session_id),
                            });
                        }
                        client = Some(new_client);
                        connecting = false;
                        let _ = events.send(TransportEvent::Status(ConnectionStatus::Connected)).await;
                    }
                    Err(err) => {
                        let _ = events.send(TransportEvent::Error(err.to_string())).await;
                        let _ = events.send(TransportEvent::Status(ConnectionStatus::Disconnected)).await;
                        retry_at = tokio::time::Instant::now() + Duration::from_secs(2);
                    }
                }
            }
            permit = async {
                match reserve_fut {
                    Some(fut) => fut.await,
                    None => std::future::pending().await,
                }
            }, if has_pending => {
                match permit {
                    Ok(permit) => {
                        if let Some(msg) = pending_sends.pop_front() {
                            permit.send(msg);
                        }
                    }
                    Err(_) => {
                        detach(&mut client, &mut pending_sends);
                        connecting = true;
                        retry_at = tokio::time::Instant::now() + Duration::from_secs(2);
                        let _ = events.send(TransportEvent::Status(ConnectionStatus::Disconnected)).await;
                    }
                }
            }
            event = async {
                match client.as_mut() {
                    Some(channel) => channel.recv_event().await,
                    None => std::future::pending().await,
                }
            } => {
                match event {
                    Some(AppEvent::Message(message)) => {
                        let _ = events.send(TransportEvent::message(message)).await;
                    }
                    Some(AppEvent::Error(error)) => {
                        let _ = events.send(TransportEvent::Error(error.to_string())).await;
                    }
                    None => {
                        detach(&mut client, &mut pending_sends);
                        connecting = true;
                        retry_at = tokio::time::Instant::now() + Duration::from_secs(2);
                        let _ = events.send(TransportEvent::Status(ConnectionStatus::Disconnected)).await;
                    }
                }
            }
        }
    }
    detach(&mut client, &mut pending_sends);
}

async fn connect_once(
    bootstrap: &BootstrapConfig,
    creds: &CredentialStore,
) -> anyhow::Result<AppChannel> {
    let token = creds.get()?.unwrap_or_default();
    let backend = resolved_backend(bootstrap);
    let url = rpc_url(&backend, &token);
    AppChannel::connect(RpcConfig::new(url))
        .await
        .map_err(|error| anyhow::anyhow!(error.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn switching_gateway_cancels_a_stalled_connect_and_disconnect_cancels_retry() {
        if !crate::test_support::require_loopback(
            "switching_gateway_cancels_a_stalled_connect_and_disconnect_cancels_retry",
        ) {
            return;
        }
        let stalled = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let stalled_backend = format!("http://{}", stalled.local_addr().unwrap());
        let bootstrap = BootstrapConfig {
            backend: Some(stalled_backend.clone()),
            ..Default::default()
        };
        let (cmd_tx, cmd_rx) = async_channel::unbounded();
        let (ev_tx, ev_rx) = async_channel::unbounded();
        let transport = tokio::spawn(run_loop(
            bootstrap,
            CredentialStore::for_backend(&stalled_backend),
            cmd_rx,
            ev_tx,
        ));
        cmd_tx
            .send(TransportCommand::Connect { session_id: None })
            .await
            .unwrap();
        let (_held_socket, _) = tokio::time::timeout(Duration::from_secs(5), stalled.accept())
            .await
            .unwrap()
            .unwrap();
        cmd_tx.send(TransportCommand::Disconnect).await.unwrap();
        tokio::time::timeout(Duration::from_secs(1), async {
            while !matches!(
                ev_rx.recv().await.unwrap(),
                TransportEvent::Status(ConnectionStatus::Disconnected)
            ) {}
        })
        .await
        .expect("disconnect must interrupt the pending handshake");

        let gateway = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let backend = format!("http://{}", gateway.local_addr().unwrap());
        let server = tokio::spawn(async move {
            // Unrelated processes probe open ports; only a WebSocket client
            // is ours.
            let mut ws = loop {
                let (socket, _) = gateway.accept().await.unwrap();
                if let Ok(ws) = tokio_tungstenite::accept_async(socket).await {
                    break ws;
                }
            };
            // A connection only counts once the protocol handshake completes.
            use futures::SinkExt;
            use ri_sdk::protocol::rpc::*;
            let frame = futures::StreamExt::next(&mut ws).await.unwrap().unwrap();
            let request: Request = serde_json::from_str(&frame.into_text().unwrap()).unwrap();
            let reply = Response::Success(Success {
                jsonrpc: JsonRpcVersion::V2,
                id: request.id.unwrap(),
                result: InitializeResult {
                    protocol_version: PROTOCOL_VERSION,
                    methods: Vec::new(),
                    event_recovery: EventRecovery::RunSnapshot,
                },
            });
            ws.send(tokio_tungstenite::tungstenite::Message::Text(
                serde_json::to_string(&reply).unwrap(),
            ))
            .await
            .unwrap();
            ws
        });
        cmd_tx
            .send(TransportCommand::Configure(BootstrapConfig {
                backend: Some(backend),
                ..Default::default()
            }))
            .await
            .unwrap();
        cmd_tx
            .send(TransportCommand::Connect { session_id: None })
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            while !matches!(
                ev_rx.recv().await.unwrap(),
                TransportEvent::Status(ConnectionStatus::Connected)
            ) {}
        })
        .await
        .expect("must dial the selected gateway, not launch settings");
        let _gateway_socket = server.await.unwrap();
        drop(cmd_tx);
        tokio::time::timeout(Duration::from_secs(1), transport)
            .await
            .unwrap()
            .unwrap();
    }

    /// The turn ends on a machine that is not this one. Everything the window
    /// knows about the finish arrives as one server message over the socket, so
    /// this drives the production transport against a gateway process on the
    /// far side of a real WebSocket and reads the completion back out.
    #[tokio::test]
    async fn a_completion_sent_by_the_gateway_reaches_the_window() {
        use futures::{SinkExt, StreamExt};
        use ri_sdk::protocol::TokenUsage;
        use tokio_tungstenite::tungstenite::Message;

        if !crate::test_support::require_loopback(
            "a_completion_sent_by_the_gateway_reaches_the_window",
        ) {
            return;
        }
        let gateway = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let backend = format!("http://{}", gateway.local_addr().unwrap());
        let server = tokio::spawn(async move {
            // Unrelated processes probe open ports; only a WebSocket client
            // is ours.
            let mut ws = loop {
                let (socket, _) = gateway.accept().await.unwrap();
                if let Ok(ws) = tokio_tungstenite::accept_async(socket).await {
                    break ws;
                }
            };
            // Handshake, then send the completion as an application event.
            let initialized = ws.next().await.unwrap().unwrap().into_text().unwrap();
            use ri_sdk::protocol::rpc::*;
            let request: Request = serde_json::from_str(&initialized).unwrap();
            let reply = Response::Success(Success {
                jsonrpc: JsonRpcVersion::V2,
                id: request.id.unwrap(),
                result: InitializeResult {
                    protocol_version: PROTOCOL_VERSION,
                    methods: Vec::new(),
                    event_recovery: EventRecovery::RunSnapshot,
                },
            });
            ws.send(Message::Text(serde_json::to_string(&reply).unwrap()))
                .await
                .unwrap();
            let completion = ServerMessage::interaction_complete_attributed(
                TokenUsage {
                    prompt_tokens: 10,
                    completion_tokens: 20,
                    total_tokens: 30,
                    cache_hit_tokens: 0,
                    cache_miss_tokens: 0,
                },
                "fixture-model",
                Some("fixture-provider".into()),
                Some("remote-session".into()),
            );
            let notification = Notification {
                jsonrpc: JsonRpcVersion::V2,
                method: APP_EVENT.to_string(),
                params: completion,
            };
            ws.send(Message::Text(serde_json::to_string(&notification).unwrap()))
                .await
                .unwrap();
            // Hold the socket open until the client has read the message.
            let _ = tokio::time::timeout(Duration::from_secs(5), ws.next()).await;
        });

        let (cmd_tx, cmd_rx) = async_channel::unbounded();
        let (ev_tx, ev_rx) = async_channel::unbounded();
        let transport = tokio::spawn(run_loop(
            BootstrapConfig {
                backend: Some(backend.clone()),
                ..Default::default()
            },
            CredentialStore::for_backend(&backend),
            cmd_rx,
            ev_tx,
        ));
        cmd_tx
            .send(TransportCommand::Connect { session_id: None })
            .await
            .unwrap();

        let completion = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let TransportEvent::Message(message) = ev_rx.recv().await.unwrap()
                    && let ServerMessage::InteractionComplete { session_id, .. } = &*message
                {
                    break session_id.clone();
                }
            }
        })
        .await
        .expect("the gateway's completion must reach the window");
        assert_eq!(completion.as_deref(), Some("remote-session"));

        drop(cmd_tx);
        let _ = tokio::time::timeout(Duration::from_secs(1), transport).await;
        let _ = tokio::time::timeout(Duration::from_secs(1), server).await;
    }

    #[test]
    fn enqueue_pending_coalesces_refreshes_preserving_read_after_write() {
        let mut pending = VecDeque::new();
        enqueue_pending(&mut pending, ClientMessage::GetSessions);
        enqueue_pending(
            &mut pending,
            ClientMessage::AttachSession {
                session_id: Some("s1".into()),
            },
        );
        enqueue_pending(&mut pending, ClientMessage::GetSessions);
        enqueue_pending(&mut pending, ClientMessage::GetSessions);
        enqueue_pending(&mut pending, ClientMessage::Ping);
        enqueue_pending(&mut pending, ClientMessage::Ping);

        assert_eq!(pending.len(), 3);
        assert!(matches!(
            pending.pop_front(),
            Some(ClientMessage::AttachSession { .. })
        ));
        assert!(matches!(
            pending.pop_front(),
            Some(ClientMessage::GetSessions)
        ));
        assert!(matches!(pending.pop_front(), Some(ClientMessage::Ping)));
    }
}
