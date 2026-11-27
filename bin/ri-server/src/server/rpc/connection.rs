use super::super::{
    app_connection::{AppConnection, Keep},
    http::{is_authorized, AuthQuery},
    Server,
};
use super::{encode, params};
use axum::{
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        Query, State,
    },
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
};
use futures::{SinkExt, StreamExt};
use ri_sdk::protocol::rpc::*;
use ri_sdk::protocol::{ClientMessage, ServerMessage};
use serde_json::value::RawValue;
use std::{
    collections::{HashMap, HashSet},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};
use tokio::sync::{Mutex, Semaphore};
use tokio_util::sync::CancellationToken;

const BASE_WRITE_TIMEOUT_SECS: u64 = 5;

fn write_timeout(bytes: usize) -> Duration {
    let extra_secs = (bytes / (1024 * 1024)) as u64;
    Duration::from_secs(BASE_WRITE_TIMEOUT_SECS.saturating_add(extra_secs))
}

pub(crate) async fn handler(
    State(server): State<Server>,
    Query(query): Query<AuthQuery>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> impl IntoResponse {
    if !is_authorized(&server.config, query.token.as_deref(), &headers) {
        return (StatusCode::UNAUTHORIZED, "unauthorized").into_response();
    }
    let Ok(permit) = server.rpc.connections.clone().try_acquire_owned() else {
        return (
            StatusCode::TOO_MANY_REQUESTS,
            "RPC connection limit reached",
        )
            .into_response();
    };
    ws.max_frame_size(usize::MAX)
        .max_message_size(usize::MAX)
        .on_upgrade(move |socket| async move {
            let _permit = permit;
            serve(socket, server).await
        })
        .into_response()
}

pub(crate) async fn schema_handler(
    State(server): State<Server>,
    Query(query): Query<AuthQuery>,
    headers: HeaderMap,
) -> impl IntoResponse {
    if !is_authorized(&server.config, query.token.as_deref(), &headers) {
        return (StatusCode::UNAUTHORIZED, "unauthorized").into_response();
    }
    axum::Json(method_schemas()).into_response()
}

enum Phase {
    New,
    Ready,
}

struct Context {
    server: Server,
    phase: Mutex<Phase>,
    subscriptions: Mutex<HashSet<RunId>>,
    pending: Mutex<HashMap<RequestId, CancellationToken>>,
    slots: Semaphore,
    closed: CancellationToken,
    should_close: AtomicBool,
    /// The desktop application session, present once the startup profile
    /// resolves. Serialized: application state is connection-scoped, exactly as
    /// the legacy socket loop was serial.
    app: Mutex<Option<AppConnection>>,
}

async fn serve(socket: WebSocket, server: Server) {
    let mut events = server.rpc.events.subscribe();
    let (app_tx, mut app_rx) = tokio::sync::mpsc::unbounded_channel::<ServerMessage>();
    let app = match AppConnection::open(server.clone(), app_tx.clone()).await {
        Ok(app) => Some(app),
        Err(error) => {
            log::error!("RPC application session unavailable: {error}");
            let _ = app_tx.send(ServerMessage::error(
                ri_sdk::protocol::ErrorCode::InternalError,
                error,
            ));
            None
        }
    };
    let context = Arc::new(Context {
        server,
        phase: Mutex::new(Phase::New),
        subscriptions: Mutex::new(HashSet::new()),
        pending: Mutex::new(HashMap::new()),
        slots: Semaphore::new(MAX_IN_FLIGHT),
        closed: CancellationToken::new(),
        should_close: AtomicBool::new(false),
        app: Mutex::new(app),
    });
    let (mut writer, mut reader) = socket.split();
    let mut tasks = tokio::task::JoinSet::new();
    loop {
        let outgoing: Option<String> = tokio::select! {
            biased;
            _ = context.server.rpc.shutdown.cancelled() => break,
            result = tasks.join_next(), if !tasks.is_empty() => {
                match result {
                    Some(Ok(wire)) => wire,
                    Some(Err(error)) => { log::error!("RPC request task failed: {error}"); break; }
                    None => None,
                }
            }
            next = reader.next(), if tasks.len() < MAX_IN_FLIGHT * 2 => {
                match next {
                    Some(Ok(Message::Text(text))) => {
                        let context = context.clone();
                        tasks.spawn(async move { process_frame(&context, &text).await });
                        None
                    }
                    Some(Ok(Message::Ping(data))) => {
                        match tokio::time::timeout(Duration::from_secs(5), writer.send(Message::Pong(data))).await {
                            Ok(Ok(())) => {}, _ => break,
                        }
                        None
                    }
                    Some(Ok(Message::Pong(_))) => None,
                    Some(Ok(Message::Close(_))) | None => break,
                    Some(Ok(Message::Binary(_))) | Some(Err(_)) => break,
                }
            }
            event = events.recv() => {
                let subscribed = context.subscriptions.lock().await;
                match deliver(event, &subscribed) {
                    Delivery::Nothing => None,
                    Delivery::Wire(wire) => Some(wire),
                    Delivery::Close => break,
                }
            }
            message = app_rx.recv() => {
                match message {
                    Some(message) => match notification_frame(APP_EVENT, &message) {
                        Ok(wire) => Some(wire),
                        Err(error) => {
                            log::error!("Failed to encode application event: {error}");
                            None
                        }
                    },
                    None => None,
                }
            }
        };
        if let Some(wire) = outgoing {
            let timeout = write_timeout(wire.len());
            match tokio::time::timeout(timeout, writer.send(Message::Text(wire))).await {
                Ok(Ok(())) => {}
                _ => break,
            }
            if context.should_close.load(Ordering::Acquire) {
                break;
            }
        }
    }
    // Synchronous requests belong to this socket. A runs.start execution has
    // its own server-owned token and survives the connection closing.
    context.closed.cancel();
    for token in context.pending.lock().await.values() {
        token.cancel();
    }
    if let Some(mut app) = context.app.lock().await.take() {
        app.close().await;
    }
    while let Some(result) = tasks.join_next().await {
        if let Err(error) = result {
            log::error!("RPC connection cleanup failed: {error}");
        }
    }
}

async fn process_frame(context: &Context, text: &str) -> Option<String> {
    let raw: Box<RawValue> = match serde_json::from_str(text) {
        Ok(raw) => raw,
        Err(_) => return response(None, Err(RpcError::new(-32700, "Parse error"))),
    };
    // RawValue must be decoded directly from the JSON deserializer; serde's
    // untagged buffering cannot preserve its raw representation.
    if raw.get().trim_start().starts_with('[') {
        let items: Vec<Box<RawValue>> = match serde_json::from_str(raw.get()) {
            Ok(items) => items,
            Err(_) => return response(None, Err(RpcError::new(-32600, "Invalid batch"))),
        };
        if items.is_empty() {
            return response(None, Err(RpcError::new(-32600, "Empty batch")));
        }
        if items.len() > MAX_IN_FLIGHT {
            return response(
                None,
                Err(RpcError::new(BUSY, "Batch exceeds request limit")),
            );
        }
        let responses = futures::stream::iter(
            items
                .into_iter()
                .map(|item| async move { process(context, item.get()).await }),
        )
        .buffer_unordered(MAX_IN_FLIGHT)
        .filter_map(|item| async move { item })
        .collect::<Vec<_>>()
        .await;
        if responses.is_empty() {
            None
        } else {
            Some(format!("[{}]", responses.join(",")))
        }
    } else {
        process(context, raw.get()).await
    }
}

async fn process(context: &Context, text: &str) -> Option<String> {
    let request: Request = match serde_json::from_str(text) {
        Ok(request) => request,
        Err(_) => return response(None, Err(RpcError::new(-32600, "Invalid request"))),
    };
    let id = request.id.clone();
    let cancel = context.closed.child_token();
    if let Some(id) = &id {
        let mut pending = context.pending.lock().await;
        if pending.contains_key(id) {
            return response(
                Some(id.clone()),
                Err(RpcError::new(CONFLICT, "Request ID already active")),
            );
        }
        pending.insert(id.clone(), cancel.clone());
    }
    let result = dispatch(context, &request, &cancel).await;
    if let Some(id) = id {
        context.pending.lock().await.remove(&id);
        response(Some(id), result)
    } else {
        None
    }
}

async fn dispatch(
    context: &Context,
    request: &Request,
    cancel: &CancellationToken,
) -> Result<Box<RawValue>, RpcError> {
    let raw = request.params.as_deref();
    if request.method == Initialize::NAME {
        let params = params::<Initialize>(raw)?;
        if params.protocol_version != PROTOCOL_VERSION {
            return Err(RpcError::invalid_params("Unsupported ri protocol version"));
        }
        *context.phase.lock().await = Phase::Ready;
        return encode(&InitializeResult {
            protocol_version: PROTOCOL_VERSION,
            methods: method_schemas()
                .into_iter()
                .map(|schema| schema.name)
                .collect(),
            event_recovery: EventRecovery::RunSnapshot,
        });
    }
    if matches!(*context.phase.lock().await, Phase::New) {
        return Err(RpcError::new(
            NOT_INITIALIZED,
            "Call system.initialize first",
        ));
    }
    let message = match request.method.as_str() {
        AttachAppSession::NAME => Some(params::<AttachAppSession>(raw)?.into()),
        SubmitAppPrompt::NAME => Some(params::<SubmitAppPrompt>(raw)?.into()),
        InterruptAppPrompt::NAME => Some(params::<InterruptAppPrompt>(raw)?.into()),
        APP_COMMAND => {
            let raw = raw.ok_or_else(|| RpcError::invalid_params("app.command needs params"))?;
            Some(
                serde_json::from_str::<ClientMessage>(raw.get())
                    .map_err(|error| RpcError::invalid_params(error.to_string()))?,
            )
        }
        _ => None,
    };
    if let Some(message) = message {
        let mut app = context.app.lock().await;
        let Some(app) = app.as_mut() else {
            return Err(RpcError::internal());
        };
        if app.handle(message).await == Keep::Close {
            context.should_close.store(true, Ordering::Release);
            return Err(RpcError::new(
                BUSY,
                "The application session closed this connection",
            ));
        }
        return encode(&Empty {});
    }
    if request.method == CancelRequest::NAME {
        let params = params::<CancelRequest>(raw)?;
        if let Some(token) = context.pending.lock().await.get(&params.request_id) {
            token.cancel();
        }
        return encode(&Empty {});
    }
    let _slot = context
        .slots
        .try_acquire()
        .map_err(|_| RpcError::new(BUSY, "Connection request limit reached"))?;
    match request.method.as_str() {
        Subscribe::NAME => {
            let request = params::<Subscribe>(raw)?;
            // Read the snapshot before taking the subscription lock: the writer
            // loop needs it to deliver events, and this call reaches the database.
            let run = super::runs::get(&context.server, &request.run_id).await?;
            let mut subscriptions = context.subscriptions.lock().await;
            if subscriptions.len() >= MAX_IN_FLIGHT && !subscriptions.contains(&request.run_id) {
                return Err(RpcError::new(BUSY, "Subscription limit reached"));
            }
            subscriptions.insert(request.run_id);
            encode(&SubscriptionResult { run })
        }
        Unsubscribe::NAME => {
            context
                .subscriptions
                .lock()
                .await
                .remove(&params::<Unsubscribe>(raw)?.run_id);
            encode(&Empty {})
        }
        _ => super::methods::dispatch(&context.server, request, cancel).await,
    }
}

fn response(id: Option<RequestId>, result: Result<Box<RawValue>, RpcError>) -> Option<String> {
    let response = match (id, result) {
        (Some(id), Ok(result)) => Response::Success(Success {
            jsonrpc: JsonRpcVersion::V2,
            id,
            result,
        }),
        (id, Err(error)) => Response::Failure(Failure {
            jsonrpc: JsonRpcVersion::V2,
            id,
            error,
        }),
        (None, Ok(_)) => return None,
    };
    match serde_json::to_string(&response) {
        Ok(wire) => Some(wire),
        Err(error) => {
            log::error!("Failed to encode RPC response: {error}");
            None
        }
    }
}

/// One event's effect on the connection's outgoing wire.
#[derive(Debug, PartialEq, Eq)]
enum Delivery {
    /// The event is not for a run this connection subscribed to.
    Nothing,
    /// A notification frame to write.
    Wire(String),
    /// The event source is gone; the connection has nothing left to wait for.
    Close,
}

/// Events are delivered only to subscribed runs. A subscriber that fell behind
/// cannot be replayed token history, so it is told to resynchronize and read the
/// authoritative state with runs.get instead of silently missing events.
fn deliver(
    event: Result<RunEvent, tokio::sync::broadcast::error::RecvError>,
    subscribed: &HashSet<RunId>,
) -> Delivery {
    let notification = match event {
        Ok(event) if subscribed.contains(&event.run_id) => notification_frame("events.run", &event),
        Ok(_) => return Delivery::Nothing,
        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
            notification_frame("events.resync_required", &Empty {})
        }
        Err(tokio::sync::broadcast::error::RecvError::Closed) => return Delivery::Close,
    };
    match notification {
        Ok(wire) => Delivery::Wire(wire),
        Err(error) => {
            log::error!("Failed to encode RPC event: {error}");
            Delivery::Nothing
        }
    }
}

fn notification_frame<P: serde::Serialize>(method: &str, params: &P) -> serde_json::Result<String> {
    serde_json::to_string(&Notification {
        jsonrpc: JsonRpcVersion::V2,
        method: method.to_string(),
        params,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn event(run: &str, sequence: u64) -> RunEvent {
        RunEvent {
            run_id: RunId(run.to_string()),
            session_id: SessionId("s".to_string()),
            sequence,
            event: RunEventKind::Text {
                text: "tick".to_string(),
            },
        }
    }

    proptest! {
        #[test]
        fn only_subscribed_runs_reach_the_wire(
            runs in proptest::collection::hash_set(any::<String>(), 0..12),
            run in any::<String>(), sequence in any::<u64>(), include in any::<bool>(),
        ) {
            let mut subscribed: HashSet<_> = runs.into_iter().map(RunId).collect();
            if include { subscribed.insert(RunId(run.clone())); } else { subscribed.remove(&RunId(run.clone())); }
            let delivery = deliver(Ok(event(&run, sequence)), &subscribed);
            if include {
                let Delivery::Wire(wire) = delivery else {
                    return Err(TestCaseError::fail("a subscribed run must deliver"));
                };
                let decoded: Notification<RunEvent> = serde_json::from_str(&wire).unwrap();
                prop_assert_eq!(decoded.method, "events.run");
                prop_assert_eq!(decoded.params.run_id.0, run);
                prop_assert_eq!(decoded.params.sequence, sequence);
            } else {
                prop_assert_eq!(delivery, Delivery::Nothing);
            }
        }

        #[test]
        fn a_lagging_subscriber_is_told_to_resynchronize(missed in 1u64..=u64::MAX) {
            let Delivery::Wire(wire) = deliver(
                Err(tokio::sync::broadcast::error::RecvError::Lagged(missed)), &HashSet::new(),
            ) else {
                return Err(TestCaseError::fail("a lagging subscriber must be notified"));
            };
            let decoded: Notification<Empty> = serde_json::from_str(&wire).unwrap();
            prop_assert_eq!(decoded.method, "events.resync_required");
        }
    }

    #[test]
    fn a_closed_event_source_closes_the_connection() {
        assert_eq!(
            deliver(
                Err(tokio::sync::broadcast::error::RecvError::Closed),
                &HashSet::new()
            ),
            Delivery::Close
        );
    }
}
