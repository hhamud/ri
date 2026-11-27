//! Typed, multiplexed RPC connection. It never replays requests on reconnect.

use crate::protocol::rpc::*;
use crate::protocol::{ClientMessage, ServerMessage};
use futures::{SinkExt, StreamExt};
use serde_json::value::RawValue;
use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};
use tokio::sync::{broadcast, mpsc, oneshot, Semaphore};
use tokio_tungstenite::{
    connect_async_with_config,
    tungstenite::{protocol::WebSocketConfig, Message},
};
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone, thiserror::Error)]
pub enum Error {
    #[error("RPC connection closed; dispatched requests may still have executed")]
    Disconnected,
    #[error("RPC deadline exceeded; the server may still be executing")]
    Timeout,
    #[error("Invalid RPC message: {0}")]
    Protocol(String),
    #[error(transparent)]
    Remote(#[from] RpcError),
}

type Reply = Result<Box<RawValue>, Error>;
type Pending = Arc<Mutex<HashMap<RequestId, oneshot::Sender<Reply>>>>;

pub struct Config {
    pub url: String,
    pub connect_timeout: Duration,
    pub request_timeout: Duration,
}

impl Config {
    pub fn new(url: impl Into<String>) -> Self {
        Self {
            url: url.into(),
            connect_timeout: Duration::from_secs(30),
            request_timeout: Duration::from_secs(130),
        }
    }
}

#[derive(Debug, Clone)]
pub enum Event {
    Run(RunEvent),
    /// Recover subscribed run snapshots; token history is not replayable.
    ResyncRequired,
}

struct Inner {
    tx: mpsc::Sender<String>,
    pending: Pending,
    events: broadcast::Sender<Event>,
    next: AtomicU64,
    permits: Arc<Semaphore>,
    cancel: CancellationToken,
    task: tokio::sync::Mutex<Option<tokio::task::JoinHandle<()>>>,
    /// Ordered, lossless stream of `app.event` messages. Taken once by the
    /// desktop transport; a broadcast channel would lag and drop UI updates.
    app: tokio::sync::Mutex<Option<mpsc::UnboundedReceiver<ServerMessage>>>,
    timeout: Duration,
}

impl Drop for Inner {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

#[derive(Clone)]
pub struct RpcClient {
    inner: Arc<Inner>,
}

struct PendingGuard {
    pending: Pending,
    id: RequestId,
}
impl Drop for PendingGuard {
    fn drop(&mut self) {
        if let Ok(mut pending) = self.pending.lock() {
            pending.remove(&self.id);
        }
    }
}

const BASE_WRITE_TIMEOUT_SECS: u64 = 10;

fn write_timeout(bytes: usize) -> Duration {
    let extra_secs = (bytes / (1024 * 1024)) as u64;
    Duration::from_secs(BASE_WRITE_TIMEOUT_SECS.saturating_add(extra_secs))
}

impl RpcClient {
    /// Connect to /v2/rpc (include a configured auth token in the URL if needed)
    /// and negotiate the application protocol. No automatic reconnect/replay.
    pub async fn connect(config: Config) -> Result<Self, Error> {
        let limits = WebSocketConfig {
            max_message_size: None,
            max_frame_size: None,
            ..Default::default()
        };
        let (socket, _) = tokio::time::timeout(
            config.connect_timeout,
            connect_async_with_config(&config.url, Some(limits), false),
        )
        .await
        .map_err(|_| Error::Timeout)?
        .map_err(|_| Error::Disconnected)?;
        let (mut writer, mut reader) = socket.split();
        let (tx, mut rx) = mpsc::channel::<String>(MAX_IN_FLIGHT);
        let pending: Pending = Arc::new(Mutex::new(HashMap::new()));
        let (events, _) = broadcast::channel(256);
        let (app_tx, app_rx) = mpsc::unbounded_channel::<ServerMessage>();
        let cancel = CancellationToken::new();
        let worker_pending = pending.clone();
        let worker_events = events.clone();
        let worker_app = app_tx.clone();
        let worker_cancel = cancel.clone();
        let task = tokio::spawn(async move {
            let result: Result<(), Error> = async {
                loop {
                    tokio::select! {
                        biased;
                        _ = worker_cancel.cancelled() => break,
                        frame = reader.next() => {
                            match frame {
                                Some(Ok(Message::Text(text))) => route_frame(&text, &worker_pending, &worker_events, &worker_app)?,
                                Some(Ok(Message::Ping(data))) => writer.send(Message::Pong(data)).await.map_err(|_| Error::Disconnected)?,
                                Some(Ok(Message::Pong(_))) => {},
                                Some(Ok(Message::Close(_))) | None => return Err(Error::Disconnected),
                                Some(Ok(Message::Binary(_) | Message::Frame(_))) => return Err(Error::Protocol("Expected a text frame".to_string())),
                                Some(Err(_)) => return Err(Error::Disconnected),
                            }
                        }
                        command = rx.recv() => {
                            let Some(command) = command else { break };
                            let timeout = write_timeout(command.len());
                            tokio::select! {
                                biased;
                                _ = worker_cancel.cancelled() => break,
                                sent = tokio::time::timeout(timeout, writer.send(Message::Text(command))) => {
                                    sent.map_err(|_| Error::Disconnected)?.map_err(|_| Error::Disconnected)?;
                                }
                            }
                        }
                    }
                }
                Ok(())
            }.await;
            let failure = result.err().unwrap_or(Error::Disconnected);
            if let Ok(mut pending) = worker_pending.lock() {
                for (_, reply) in pending.drain() {
                    // A dropped request future no longer has a receiver.
                    let _ = reply.send(Err(failure.clone()));
                }
            }
            worker_cancel.cancel();
        });
        let client = Self {
            inner: Arc::new(Inner {
                tx,
                pending,
                events,
                next: AtomicU64::new(1),
                permits: Arc::new(Semaphore::new(MAX_IN_FLIGHT)),
                cancel,
                task: tokio::sync::Mutex::new(Some(task)),
                app: tokio::sync::Mutex::new(Some(app_rx)),
                timeout: config.request_timeout,
            }),
        };
        let initialized = client
            .call::<Initialize>(&InitializeParams {
                protocol_version: PROTOCOL_VERSION,
            })
            .await;
        match initialized {
            Ok(result) if result.protocol_version == PROTOCOL_VERSION => {}
            result => {
                client.close().await?;
                return Err(match result {
                    Ok(_) => Error::Protocol(
                        "Server selected an unsupported protocol version".to_string(),
                    ),
                    Err(error) => error,
                });
            }
        }
        Ok(client)
    }

    pub fn events(&self) -> broadcast::Receiver<Event> {
        self.inner.events.subscribe()
    }

    /// Take the ordered application-event stream. Call once per connection: the
    /// desktop transport passes these to its UI unchanged.
    pub async fn take_app_events(&self) -> Option<mpsc::UnboundedReceiver<ServerMessage>> {
        self.inner.app.lock().await.take()
    }

    pub async fn call<M: Method>(&self, params: &M::Params) -> Result<M::Output, Error> {
        self.call_with_timeout::<M>(params, self.inner.timeout)
            .await
    }

    /// Dropping/timing out this future stops waiting, not remote execution.
    /// Use a server deadline or runs.cancel for cancellation with known identity.
    pub async fn call_with_timeout<M: Method>(
        &self,
        params: &M::Params,
        timeout: Duration,
    ) -> Result<M::Output, Error> {
        tokio::time::timeout(timeout, self.call_inner::<M>(params, None))
            .await
            .map_err(|_| Error::Timeout)?
    }

    async fn call_inner<M: Method>(
        &self,
        params: &M::Params,
        cancellation: Option<&CancellationToken>,
    ) -> Result<M::Output, Error> {
        self.exchange::<M::Params, M::Output>(M::NAME, params, cancellation)
            .await
    }

    /// One request/response exchange for any method name. `Method`-typed calls
    /// go through [`Self::call`]; this exists for the application bridge, whose
    /// parameter type is the desktop's typed message enum rather than a
    /// generated params struct.
    async fn exchange<P: serde::Serialize + ?Sized, T: serde::de::DeserializeOwned>(
        &self,
        method: &str,
        params: &P,
        cancellation: Option<&CancellationToken>,
    ) -> Result<T, Error> {
        let _permit = self
            .inner
            .permits
            .acquire()
            .await
            .map_err(|_| Error::Disconnected)?;
        if self.inner.cancel.is_cancelled() {
            return Err(Error::Disconnected);
        }
        let id = RequestId::Text(format!(
            "client-{}",
            self.inner.next.fetch_add(1, Ordering::Relaxed)
        ));
        let params =
            serde_json::value::to_raw_value(params).map_err(|e| Error::Protocol(e.to_string()))?;
        let wire = serde_json::to_string(&Request {
            jsonrpc: JsonRpcVersion::V2,
            id: Some(id.clone()),
            method: method.to_string(),
            params: Some(params),
        })
        .map_err(|e| Error::Protocol(e.to_string()))?;
        let (tx, rx) = oneshot::channel();
        self.inner
            .pending
            .lock()
            .map_err(|_| Error::Disconnected)?
            .insert(id.clone(), tx);
        let _guard = PendingGuard {
            pending: self.inner.pending.clone(),
            id: id.clone(),
        };
        self.inner
            .tx
            .send(wire)
            .await
            .map_err(|_| Error::Disconnected)?;
        let mut rx = rx;
        let wait_for_cancel = async {
            match cancellation {
                Some(token) => token.cancelled().await,
                None => std::future::pending::<()>().await,
            }
        };
        let result = tokio::select! {
            biased;
            result = &mut rx => result.map_err(|_| Error::Disconnected)??,
            _ = self.inner.cancel.cancelled() => return Err(Error::Disconnected),
            _ = wait_for_cancel => {
                // Notification avoids occupying another pending-request slot
                // when all completion slots are in use. Wait for the original
                // terminal response rather than equating acceptance with cleanup.
                let params = serde_json::value::to_raw_value(&CancelRequestParams { request_id: id }).map_err(|e| Error::Protocol(e.to_string()))?;
                let request = Request { jsonrpc: JsonRpcVersion::V2, id: None, method: CancelRequest::NAME.to_string(), params: Some(params) };
                let wire = serde_json::to_string(&request).map_err(|e| Error::Protocol(e.to_string()))?;
                self.inner.tx.send(wire).await.map_err(|_| Error::Disconnected)?;
                tokio::select! {
                    result = rx => result.map_err(|_| Error::Disconnected)??,
                    _ = self.inner.cancel.cancelled() => return Err(Error::Disconnected),
                }
            }
        };
        serde_json::from_str(result.get()).map_err(|error| Error::Protocol(error.to_string()))
    }

    /// Send one typed application operation. Promoted operations use dedicated
    /// methods; remaining operations use the desktop bridge. The call
    /// resolves when the server has accepted the command; its replies and
    /// streaming output arrive on the queue from [`Self::take_app_events`].
    pub async fn command(&self, message: &ClientMessage) -> Result<Empty, Error> {
        match message {
            ClientMessage::AttachSession { session_id } => {
                return self
                    .attach_app_session(&AttachAppSessionParams {
                        session_id: session_id.clone(),
                    })
                    .await;
            }
            ClientMessage::Prompt {
                content,
                session_id,
                attachments,
                mode,
            } => {
                return self
                    .submit_app_prompt(&SubmitAppPromptParams {
                        content: content.clone(),
                        session_id: session_id.clone(),
                        attachments: attachments.clone(),
                        mode: mode.clone(),
                    })
                    .await;
            }
            ClientMessage::Interrupt => return self.interrupt_app_prompt().await,
            ClientMessage::InterruptSession { session_id } => {
                return self.interrupt_app_session(session_id.clone()).await;
            }
            _ => {}
        }
        tokio::time::timeout(
            self.inner.timeout,
            self.exchange::<ClientMessage, Empty>(APP_COMMAND, message, None),
        )
        .await
        .map_err(|_| Error::Timeout)?
    }

    pub async fn attach_app_session(
        &self,
        params: &AttachAppSessionParams,
    ) -> Result<Empty, Error> {
        self.call::<AttachAppSession>(params).await
    }

    pub async fn submit_app_prompt(&self, params: &SubmitAppPromptParams) -> Result<Empty, Error> {
        self.call::<SubmitAppPrompt>(params).await
    }

    pub async fn interrupt_app_prompt(&self) -> Result<Empty, Error> {
        self.call::<InterruptAppPrompt>(&InterruptAppPromptParams::default())
            .await
    }

    pub async fn interrupt_app_session(
        &self,
        session_id: impl Into<String>,
    ) -> Result<Empty, Error> {
        self.call::<InterruptAppPrompt>(&InterruptAppPromptParams {
            session_id: Some(session_id.into()),
        })
        .await
    }

    pub async fn complete(&self, params: &CompleteParams) -> Result<CompleteResult, Error> {
        self.call::<Complete>(params).await
    }
    pub async fn complete_cancellable(
        &self,
        params: &CompleteParams,
        cancellation: &CancellationToken,
    ) -> Result<CompleteResult, Error> {
        tokio::time::timeout(
            self.inner.timeout,
            self.call_inner::<Complete>(params, Some(cancellation)),
        )
        .await
        .map_err(|_| Error::Timeout)?
    }
    pub async fn create_session(
        &self,
        params: &CreateSessionParams,
    ) -> Result<CreateSessionResult, Error> {
        self.call::<CreateSession>(params).await
    }
    pub async fn start_run(&self, params: &StartRunParams) -> Result<StartRunResult, Error> {
        self.call::<StartRun>(params).await
    }
    pub async fn get_run(&self, run_id: RunId) -> Result<RunSnapshot, Error> {
        self.call::<GetRun>(&RunParams { run_id }).await
    }
    pub async fn cancel_run(&self, run_id: RunId) -> Result<RunSnapshot, Error> {
        self.call::<CancelRun>(&RunParams { run_id }).await
    }
    pub async fn subscribe(&self, run_id: RunId) -> Result<SubscriptionResult, Error> {
        self.call::<Subscribe>(&SubscribeParams { run_id }).await
    }
    pub async fn unsubscribe(&self, run_id: RunId) -> Result<Empty, Error> {
        self.call::<Unsubscribe>(&SubscribeParams { run_id }).await
    }

    pub async fn close(&self) -> Result<(), Error> {
        self.inner.cancel.cancel();
        let mut task = self.inner.task.lock().await;
        if let Some(task) = task.take() {
            task.await
                .map_err(|error| Error::Protocol(error.to_string()))?;
        }
        Ok(())
    }
}

fn route_frame(
    text: &str,
    pending: &Pending,
    events: &broadcast::Sender<Event>,
    app: &mpsc::UnboundedSender<ServerMessage>,
) -> Result<(), Error> {
    if let Ok(response) = serde_json::from_str::<RawResponse>(text) {
        let result = match (response.result, response.error) {
            (Some(result), None) => Ok(result),
            (None, Some(error)) => Err(Error::Remote(error)),
            _ => {
                return Err(Error::Protocol(
                    "Expected exactly one of result or error".to_string(),
                ))
            }
        };
        let id = response
            .id
            .ok_or_else(|| Error::Protocol("Uncorrelated RPC error".to_string()))?;
        if let Some(reply) = pending.lock().map_err(|_| Error::Disconnected)?.remove(&id) {
            // Late responses for abandoned futures have no receiver.
            let _ = reply.send(result);
        }
        return Ok(());
    }
    let notification: Notification<Box<RawValue>> =
        serde_json::from_str(text).map_err(|error| Error::Protocol(error.to_string()))?;
    if notification.method == APP_EVENT {
        let message: ServerMessage = serde_json::from_str(notification.params.get())
            .map_err(|error| Error::Protocol(error.to_string()))?;
        // The desktop queue is unbounded and ordered; a closed receiver means
        // the owner is gone, which ends this transport on the next frame.
        let _ = app.send(message);
        return Ok(());
    }
    let event = match notification.method.as_str() {
        "events.run" => Event::Run(
            serde_json::from_str(notification.params.get())
                .map_err(|error| Error::Protocol(error.to_string()))?,
        ),
        "events.resync_required" => Event::ResyncRequired,
        _ => return Ok(()), // Negotiated clients tolerate unknown event kinds.
    };
    // No listeners is normal; lagging listeners get broadcast::RecvError::Lagged.
    let _ = events.send(event);
    Ok(())
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct RawResponse {
    #[serde(rename = "jsonrpc")]
    _version: JsonRpcVersion,
    #[serde(default, deserialize_with = "present_id")]
    id: Option<RequestId>,
    #[serde(default, deserialize_with = "present_result")]
    result: Option<Box<RawValue>>,
    error: Option<RpcError>,
}

fn present_id<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<RequestId>, D::Error> {
    <RequestId as serde::Deserialize>::deserialize(deserializer).map(Some)
}

fn present_result<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Box<RawValue>>, D::Error> {
    <Box<RawValue> as serde::Deserialize>::deserialize(deserializer).map(Some)
}

/// Pacing parameters for [`AppChannel`]'s command pipeline.
///
/// Neither value is a hard rejection cap: callers await capacity via
/// [`AppChannel::send`] or [`AppChannel::reserve`], and a single message larger
/// than the byte budget acquires the entire budget once earlier queued commands
/// drain so it is never rejected or deadlocked.
const APP_OUTBOX_SLOTS: usize = 32;
const APP_OUTBOX_BUDGET_KIB: u32 = 16 * 1024;

fn estimated_message_kib(message: &ClientMessage) -> u32 {
    let bytes = match message {
        ClientMessage::Prompt { content, .. } => content.len(),
        ClientMessage::EditMessage { new_content, .. } => new_content.len(),
        ClientMessage::RunTool { arguments, .. } => arguments.len(),
        ClientMessage::PanelSnapshot {
            text,
            outer_html,
            image,
            ..
        } => {
            text.as_deref().map_or(0, str::len)
                + outer_html.as_deref().map_or(0, str::len)
                + image.as_ref().map_or(0, |img| img.data_b64.len())
        }
        ClientMessage::WorkspaceFileAction {
            action:
                crate::protocol::WorkspaceFileActionPayload::UploadWorkspaceFile { data_b64, .. },
        } => data_b64.len(),
        _ => 0,
    };
    let kib = bytes.div_ceil(1024);
    u32::try_from(kib)
        .unwrap_or(APP_OUTBOX_BUDGET_KIB)
        .clamp(1, APP_OUTBOX_BUDGET_KIB)
}

struct QueuedCommand {
    message: ClientMessage,
    _budget: tokio::sync::OwnedSemaphorePermit,
}

/// Reserved slot and byte-budget capacity on an [`AppChannel`].
pub struct CommandPermit {
    slot: mpsc::OwnedPermit<QueuedCommand>,
    budget: tokio::sync::OwnedSemaphorePermit,
}

impl CommandPermit {
    /// Submit the command that this permit was reserved for.
    pub fn send(self, message: ClientMessage) {
        self.slot.send(QueuedCommand {
            message,
            _budget: self.budget,
        });
    }
}

/// Either a server-pushed application event or a per-command RPC error reported
/// by [`AppChannel`]'s background sender pipeline.
#[derive(Debug)]
#[allow(clippy::large_enum_variant)] // `Message` is the common streamed variant; avoid boxing per event.
pub enum AppEvent {
    Message(ServerMessage),
    Error(Error),
}

/// The application channel: ordered commands in, ordered application events
/// out, over one RPC connection.
///
/// This is the supported way to drive a ri application session from a client
/// process. Commands are serialized through a single pipeline because the
/// server's application state is connection-scoped; a command is never replayed
/// on reconnect, and the event stream ends when the connection does.
pub struct AppChannel {
    client: RpcClient,
    outbox: mpsc::Sender<QueuedCommand>,
    budget: Arc<Semaphore>,
    events: mpsc::UnboundedReceiver<ServerMessage>,
    errors: mpsc::UnboundedReceiver<Error>,
    errors_closed: bool,
    sender_task: tokio::task::JoinHandle<()>,
}

impl AppChannel {
    pub async fn connect(config: Config) -> Result<Self, Error> {
        let client = RpcClient::connect(config).await?;
        let events = client
            .take_app_events()
            .await
            .ok_or_else(|| Error::Protocol("application event stream already taken".to_string()))?;
        Ok(Self::from_parts(client, events))
    }

    fn from_parts(client: RpcClient, events: mpsc::UnboundedReceiver<ServerMessage>) -> Self {
        let (outbox, mut out_rx) = mpsc::channel::<QueuedCommand>(APP_OUTBOX_SLOTS);
        let budget = Arc::new(Semaphore::new(APP_OUTBOX_BUDGET_KIB as usize));
        let (errors_tx, errors) = mpsc::unbounded_channel::<Error>();
        let sender = client.clone();
        let sender_budget = budget.clone();
        let sender_task = tokio::spawn(async move {
            while let Some(queued) = out_rx.recv().await {
                match sender.command(&queued.message).await {
                    Ok(_) => {}
                    Err(Error::Disconnected) => {
                        // Transport is gone: close the client so the event
                        // stream terminates too instead of leaving a zombie
                        // connection.
                        sender_budget.close();
                        let _ = sender.close().await;
                        break;
                    }
                    Err(error) => {
                        // A per-command RPC error or timeout must not tear down
                        // the command pipeline; surface the real error and keep
                        // serving subsequent commands.
                        let _ = errors_tx.send(error);
                    }
                }
            }
            sender_budget.close();
        });
        Self {
            client,
            outbox,
            budget,
            events,
            errors,
            errors_closed: false,
            sender_task,
        }
    }

    /// Reserve backpressure capacity (both slot and byte budget) for `message`
    /// without borrowing `self`, so multiplexed loops can await outgoing
    /// capacity alongside incoming events and control commands.
    pub fn reserve(
        &self,
        message: &ClientMessage,
    ) -> impl std::future::Future<Output = Result<CommandPermit, Error>> + Send + 'static {
        let outbox = self.outbox.clone();
        let budget = self.budget.clone();
        let units = estimated_message_kib(message);
        async move {
            let slot = outbox
                .reserve_owned()
                .await
                .map_err(|_| Error::Disconnected)?;
            let budget = budget
                .acquire_many_owned(units)
                .await
                .map_err(|_| Error::Disconnected)?;
            Ok(CommandPermit { slot, budget })
        }
    }

    /// Queue one application command, awaiting backpressure when the pipeline
    /// is saturated. Ordered with respect to every other command queued before
    /// the connection ends.
    pub async fn send(&self, message: ClientMessage) -> Result<(), Error> {
        let permit = self.reserve(&message).await?;
        permit.send(message);
        Ok(())
    }

    /// Queue a command and wait until the server has accepted it.
    pub async fn call(&self, message: &ClientMessage) -> Result<Empty, Error> {
        self.client.command(message).await
    }

    pub fn try_recv(&mut self) -> Result<ServerMessage, mpsc::error::TryRecvError> {
        self.events.try_recv()
    }

    /// The next application event, or `None` once the connection is gone.
    pub async fn recv(&mut self) -> Option<ServerMessage> {
        self.events.recv().await
    }

    /// The next server-pushed application event or per-command RPC error, or
    /// `None` once the connection is gone.
    pub async fn recv_event(&mut self) -> Option<AppEvent> {
        loop {
            tokio::select! {
                biased;
                error = self.errors.recv(), if !self.errors_closed => {
                    match error {
                        Some(error) => return Some(AppEvent::Error(error)),
                        None => self.errors_closed = true,
                    }
                }
                message = self.events.recv() => {
                    return message.map(AppEvent::Message);
                }
            }
        }
    }

    pub fn client(&self) -> &RpcClient {
        &self.client
    }

    pub async fn close(self) -> Result<(), Error> {
        self.sender_task.abort();
        self.budget.close();
        self.client.close().await
    }
}

impl Drop for AppChannel {
    fn drop(&mut self) {
        // Dropping a connection must stop its command pipeline too; otherwise the
        // task keeps the socket alive and the server sees a client that never
        // left.
        self.sender_task.abort();
        self.budget.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn id() -> impl Strategy<Value = RequestId> {
        prop_oneof![
            any::<String>().prop_map(RequestId::Text),
            any::<i64>().prop_map(RequestId::Number),
            Just(RequestId::Null)
        ]
    }

    fn disconnected_client() -> (RpcClient, mpsc::Receiver<String>) {
        let (tx, rx) = mpsc::channel(16);
        let (events, _) = broadcast::channel(16);
        let (_, app) = mpsc::unbounded_channel();
        (
            RpcClient {
                inner: Arc::new(Inner {
                    tx,
                    pending: Arc::new(Mutex::new(HashMap::new())),
                    events,
                    next: AtomicU64::new(1),
                    permits: Arc::new(Semaphore::new(MAX_IN_FLIGHT)),
                    cancel: CancellationToken::new(),
                    task: tokio::sync::Mutex::new(None),
                    app: tokio::sync::Mutex::new(Some(app)),
                    timeout: Duration::from_secs(2),
                }),
            },
            rx,
        )
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(64))]

        #[test]
        fn desktop_commands_use_dedicated_methods(
            session in proptest::option::of(any::<String>()), content in any::<String>(), follow_up in any::<bool>(),
            files in proptest::option::of(proptest::collection::vec((any::<String>(), any::<String>()), 0..4)),
        ) {
            let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            runtime.block_on(async {
                let (client, mut wire) = disconnected_client();
                let mode = if follow_up { crate::protocol::PromptMode::FollowUp } else { crate::protocol::PromptMode::Steer };
                let attachments: Option<Vec<_>> = files.map(|files| files.into_iter().map(|(name, path)| crate::protocol::AttachmentSpec { name, path }).collect());
                let cases = [
                    (
                        ClientMessage::AttachSession { session_id: session.clone() },
                        AttachAppSession::NAME,
                        serde_json::to_string(&AttachAppSessionParams { session_id: session.clone() }).unwrap(),
                    ),
                    (
                        ClientMessage::Prompt {
                            content: content.clone(),
                            session_id: session.clone(),
                            attachments: attachments.clone(),
                            mode: mode.clone(),
                        },
                        SubmitAppPrompt::NAME,
                        serde_json::to_string(&SubmitAppPromptParams {
                            content,
                            session_id: session.clone(),
                            attachments,
                            mode,
                        }).unwrap(),
                    ),
                    (
                        ClientMessage::Interrupt,
                        InterruptAppPrompt::NAME,
                        serde_json::to_string(&InterruptAppPromptParams::default()).unwrap(),
                    ),
                    (
                        ClientMessage::InterruptSession {
                            session_id: session.clone().unwrap_or_else(|| "s-target".to_string()),
                        },
                        InterruptAppPrompt::NAME,
                        serde_json::to_string(&InterruptAppPromptParams {
                            session_id: Some(session.unwrap_or_else(|| "s-target".to_string())),
                        }).unwrap(),
                    ),
                    (
                        ClientMessage::Ping,
                        APP_COMMAND,
                        serde_json::to_string(&ClientMessage::Ping).unwrap(),
                    ),
                ];
                for (message, method, params) in cases {
                    let caller = client.clone();
                    let call = tokio::spawn(async move { caller.command(&message).await });
                    let frame = tokio::time::timeout(Duration::from_secs(2), wire.recv()).await.unwrap().unwrap();
                    let request: Request = serde_json::from_str(&frame).unwrap();
                    prop_assert_eq!(request.method, method);
                    let actual = request.params.unwrap();
                    prop_assert_eq!(actual.get(), params);
                    let response = serde_json::to_string(&Success { jsonrpc: JsonRpcVersion::V2, id: request.id.unwrap(), result: Empty {} }).unwrap();
                    let (app, _) = mpsc::unbounded_channel();
                    route_frame(&response, &client.inner.pending, &client.inner.events, &app).unwrap();
                    prop_assert!(call.await.unwrap().is_ok());
                }
                Ok(())
            })?;
        }
    }

    proptest! {
        #[test]
        fn responses_match_ids_in_any_arrival_order(
            replies in proptest::collection::hash_map(id(), (any::<i32>(), any::<String>(), any::<bool>(), any::<u64>()), 1..24),
        ) {
            let pending: Pending = Arc::new(Mutex::new(HashMap::new()));
            let (events, _) = broadcast::channel(16);
            let (app, mut app_rx) = mpsc::unbounded_channel();
            let mut receivers = Vec::new();
            for (id, (code, text, fail, _)) in &replies {
                let (tx, rx) = oneshot::channel();
                pending.lock().unwrap().insert(id.clone(), tx);
                receivers.push((rx, *code, text.clone(), *fail));
            }
            let mut arrival: Vec<_> = replies.iter().collect();
            arrival.sort_by_key(|(_, (_, _, _, priority))| *priority);
            for (id, (code, text, fail, _)) in arrival {
                let wire = if *fail {
                    serde_json::to_string(&Failure { jsonrpc: JsonRpcVersion::V2, id: Some(id.clone()), error: RpcError::new(*code, text) }).unwrap()
                } else {
                    serde_json::to_string(&Success { jsonrpc: JsonRpcVersion::V2, id: id.clone(), result: text }).unwrap()
                };
                route_frame(&wire, &pending, &events, &app).unwrap();
                // Duplicate/late responses must not consume another caller.
                route_frame(&wire, &pending, &events, &app).unwrap();
            }
            for (mut receiver, code, text, fail) in receivers {
                match receiver.try_recv().unwrap() {
                    Err(Error::Remote(error)) if fail => {
                        prop_assert_eq!(error, RpcError::new(code, text));
                    }
                    Ok(result) if !fail => {
                        prop_assert_eq!(serde_json::from_str::<String>(result.get()).unwrap(), text);
                    }
                    other => return Err(TestCaseError::fail(format!("wrong correlated response: {other:?}"))),
                }
            }
            prop_assert!(pending.lock().unwrap().is_empty());
            prop_assert!(app_rx.try_recv().is_err());
        }

        #[test]
        fn application_notifications_remain_ordered_and_do_not_complete_requests(
            texts in proptest::collection::vec(any::<String>(), 0..40), request_id in id(),
        ) {
            let (tx, mut rx) = oneshot::channel();
            let pending: Pending = Arc::new(Mutex::new(HashMap::from([(request_id.clone(), tx)])));
            let (events, mut event_rx) = broadcast::channel(16);
            let (app, mut app_rx) = mpsc::unbounded_channel();
            for text in &texts {
                let wire = serde_json::to_string(&Notification {
                    jsonrpc: JsonRpcVersion::V2, method: APP_EVENT.to_string(), params: ServerMessage::notice(text),
                }).unwrap();
                route_frame(&wire, &pending, &events, &app).unwrap();
            }
            for expected in texts {
                let ServerMessage::Notice { message } = app_rx.try_recv().unwrap() else {
                    return Err(TestCaseError::fail("wrong application event"));
                };
                prop_assert_eq!(message, expected);
            }
            prop_assert!(rx.try_recv().is_err());
            prop_assert!(pending.lock().unwrap().contains_key(&request_id));
            prop_assert!(app_rx.try_recv().is_err());
            prop_assert!(event_rx.try_recv().is_err());
        }

        #[test]
        fn null_results_complete_requests(id in id()) {
            let (tx, mut rx) = oneshot::channel();
            let pending: Pending = Arc::new(Mutex::new(HashMap::from([(id.clone(), tx)])));
            let (events, _) = broadcast::channel(1);
            let (app, _) = mpsc::unbounded_channel();
            let wire = serde_json::to_string(&Success { jsonrpc: JsonRpcVersion::V2, id, result: () }).unwrap();
            route_frame(&wire, &pending, &events, &app).unwrap();
            let result = rx.try_recv().unwrap().unwrap();
            prop_assert_eq!(result.get(), "null");
            prop_assert!(pending.lock().unwrap().is_empty());
        }

        #[test]
        fn invalid_response_shapes_do_not_complete_requests(id in id(), both_fields in any::<bool>()) {
            let (tx, mut rx) = oneshot::channel();
            let pending: Pending = Arc::new(Mutex::new(HashMap::from([(id.clone(), tx)])));
            let (events, _) = broadcast::channel(1);
            let (app, _) = mpsc::unbounded_channel();
            let fields = if both_fields { r#","result":null,"error":{"code":-1,"message":"failure"}"# } else { "" };
            let wire = format!(r#"{{"jsonrpc":"2.0","id":{}{fields}}}"#, serde_json::to_string(&id).unwrap());
            prop_assert!(matches!(route_frame(&wire, &pending, &events, &app), Err(Error::Protocol(_))));
            prop_assert!(rx.try_recv().is_err());
            prop_assert!(pending.lock().unwrap().contains_key(&id));
        }
    }

    #[tokio::test]
    async fn large_frames_above_two_megabytes_round_trip() {
        let (client, mut wire) = disconnected_client();
        let big = "a".repeat(3 * 1024 * 1024);
        let caller = client.clone();
        let big_send = big.clone();
        let call = tokio::spawn(async move {
            caller
                .command(&ClientMessage::Prompt {
                    content: big_send,
                    session_id: None,
                    attachments: None,
                    mode: crate::protocol::PromptMode::Steer,
                })
                .await
        });
        let frame = tokio::time::timeout(Duration::from_secs(5), wire.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(frame.len() > 3 * 1024 * 1024);
        let request: Request = serde_json::from_str(&frame).unwrap();
        let response = serde_json::to_string(&Success {
            jsonrpc: JsonRpcVersion::V2,
            id: request.id.unwrap(),
            result: Empty {},
        })
        .unwrap();
        let (app_tx, mut app_rx) = mpsc::unbounded_channel();
        route_frame(
            &response,
            &client.inner.pending,
            &client.inner.events,
            &app_tx,
        )
        .unwrap();
        assert!(call.await.unwrap().is_ok());

        // Also verify incoming >2 MiB app notifications are accepted.
        let notif = serde_json::to_string(&Notification {
            jsonrpc: JsonRpcVersion::V2,
            method: APP_EVENT.to_string(),
            params: ServerMessage::notice(&big),
        })
        .unwrap();
        assert!(notif.len() > 3 * 1024 * 1024);
        route_frame(&notif, &client.inner.pending, &client.inner.events, &app_tx).unwrap();
        let ServerMessage::Notice { message } = app_rx.try_recv().unwrap() else {
            panic!("expected notice");
        };
        assert_eq!(message.len(), big.len());
    }

    #[tokio::test]
    async fn app_channel_backpressures_beyond_old_cap_and_accepts_oversized_payloads() {
        let (client, mut wire) = disconnected_client();
        let events = client.take_app_events().await.unwrap();
        let channel = AppChannel::from_parts(client.clone(), events);
        let responder = tokio::spawn(async move {
            let (app_tx, _) = mpsc::unbounded_channel();
            let mut count = 0usize;
            while let Some(frame) = wire.recv().await {
                let request: Request = serde_json::from_str(&frame).unwrap();
                let response = serde_json::to_string(&Success {
                    jsonrpc: JsonRpcVersion::V2,
                    id: request.id.unwrap(),
                    result: Empty {},
                })
                .unwrap();
                route_frame(
                    &response,
                    &client.inner.pending,
                    &client.inner.events,
                    &app_tx,
                )
                .unwrap();
                count += 1;
                if count == 81 {
                    break;
                }
            }
            count
        });

        // 80 commands exceeds the old 64-item hardcap; async backpressure
        // paces them without failing.
        for _ in 0..80 {
            channel.send(ClientMessage::Ping).await.unwrap();
        }
        // A single payload larger than the 16 MiB soft byte budget is still
        // admitted once prior commands drain (no hard rejection or deadlock).
        channel
            .send(ClientMessage::WorkspaceFileAction {
                action: crate::protocol::WorkspaceFileActionPayload::UploadWorkspaceFile {
                    workspace_id: "ws".into(),
                    path: None,
                    name: "big.bin".into(),
                    data_b64: "A".repeat(18 * 1024 * 1024),
                },
            })
            .await
            .unwrap();

        let processed = tokio::time::timeout(Duration::from_secs(10), responder)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(processed, 81);
    }

    #[tokio::test]
    async fn app_channel_surfaces_command_errors_without_killing_pipeline() {
        let (client, mut wire) = disconnected_client();
        let (app_tx, events) = mpsc::unbounded_channel();
        let mut channel = AppChannel::from_parts(client.clone(), events);

        let responder = tokio::spawn(async move {
            // First command fails with a remote RPC error.
            let frame1 = wire.recv().await.unwrap();
            let req1: Request = serde_json::from_str(&frame1).unwrap();
            let fail = serde_json::to_string(&Failure {
                jsonrpc: JsonRpcVersion::V2,
                id: req1.id,
                error: RpcError::invalid_params("bad payload"),
            })
            .unwrap();
            route_frame(&fail, &client.inner.pending, &client.inner.events, &app_tx).unwrap();

            // Second command succeeds, proving the pipeline stayed alive.
            let frame2 = wire.recv().await.unwrap();
            let req2: Request = serde_json::from_str(&frame2).unwrap();
            let ok = serde_json::to_string(&Success {
                jsonrpc: JsonRpcVersion::V2,
                id: req2.id.unwrap(),
                result: Empty {},
            })
            .unwrap();
            route_frame(&ok, &client.inner.pending, &client.inner.events, &app_tx).unwrap();
        });

        channel.send(ClientMessage::Ping).await.unwrap();
        channel.send(ClientMessage::GetSessions).await.unwrap();

        let event = tokio::time::timeout(Duration::from_secs(5), channel.recv_event())
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(
            event,
            AppEvent::Error(Error::Remote(ref err)) if err.message == "bad payload"
        ));
        tokio::time::timeout(Duration::from_secs(5), responder)
            .await
            .unwrap()
            .unwrap();
    }
}
