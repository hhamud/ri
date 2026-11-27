//! Durable execution identity with supervised, session-scoped cancellation.

use ri_session::SessionManager;
use super::super::{
    db::session::SessionRepository,
    session_engine::{PromptRequest, SessionEngine},
    Server,
};
use super::{internal, timeout};
use futures::FutureExt;
use ri_sdk::{
    protocol::{rpc::*, PromptMode, ServerMessage},
};
use std::{
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
    time::Duration,
};
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

#[derive(Clone)]
pub(super) struct Control {
    pub cancel: CancellationToken,
    session_id: SessionId,
    sequence: Arc<AtomicU64>,
}

pub(super) async fn get(server: &Server, id: &RunId) -> Result<RunSnapshot, RpcError> {
    let row = sqlx::query_as::<_, (String, String)>(
        "SELECT session_id, state_json FROM rpc_runs WHERE id = ?",
    )
    .bind(&id.0)
    .fetch_optional(server.db.pool())
    .await
    .map_err(internal)?
    .ok_or_else(|| RpcError::new(NOT_FOUND, "Run not found"))?;
    Ok(RunSnapshot {
        run_id: id.clone(),
        session_id: SessionId(row.0),
        state: serde_json::from_str(&row.1).map_err(internal)?,
    })
}

pub(super) async fn cancel(server: &Server, id: &RunId) -> Result<RunSnapshot, RpcError> {
    let snapshot = get(server, id).await?;
    if snapshot.state.is_terminal() {
        return Ok(snapshot);
    }
    let controls = server.rpc.controls.lock().await;
    if let Some(control) = controls.get(id) {
        // Persist the accepted request before signalling it. The worker cannot
        // publish terminal state until this lock is released.
        set_state(server, id, control, &RunState::Cancelling).await?;
        control.cancel.cancel();
    }
    drop(controls);
    get(server, id).await
}

pub(super) async fn start(
    server: &Server,
    request: StartRunParams,
) -> Result<StartRunResult, RpcError> {
    let deadline = timeout(request.timeout_secs, 600, 3600)?;
    if request.prompt.trim().is_empty() || request.prompt.len() > 1024 * 1024 {
        return Err(RpcError::invalid_params(
            "prompt must contain 1..=1048576 bytes",
        ));
    }
    if request
        .request_key
        .as_ref()
        .is_some_and(|key| key.trim().is_empty() || key.len() > 256)
    {
        return Err(RpcError::invalid_params(
            "request_key must contain 1..=256 bytes",
        ));
    }
    let request_json = serde_json::to_string(&request).map_err(internal)?;
    let _start = server.rpc.starts.lock().await;
    if server.rpc.shutdown.is_cancelled() {
        return Err(RpcError::new(BUSY, "Server is shutting down"));
    }
    if let Some(key) = &request.request_key {
        let existing = sqlx::query_as::<_, (String, String)>(
            "SELECT id, request_json FROM rpc_runs WHERE session_id = ? AND request_key = ?",
        )
        .bind(&request.session_id.0)
        .bind(key)
        .fetch_optional(server.db.pool())
        .await
        .map_err(internal)?;
        if let Some((id, input)) = existing {
            if input != request_json {
                return Err(RpcError::new(
                    CONFLICT,
                    "request_key was already used with different inputs",
                ));
            }
            return Ok(StartRunResult {
                run_id: RunId(id),
                session_id: request.session_id,
            });
        }
    }
    if server.db.session_archived(&request.session_id.0).await != Some(false) {
        return Err(RpcError::new(NOT_FOUND, "Session is missing or archived"));
    }
    if server
        .rpc
        .controls
        .lock()
        .await
        .values()
        .any(|control| control.session_id == request.session_id)
    {
        return Err(RpcError::new(BUSY, "Session already has an active run"));
    }
    let permit = server
        .rpc
        .slots
        .clone()
        .try_acquire_owned()
        .map_err(|_| RpcError::new(BUSY, "Server execution limit reached"))?;
    let session = load_session(server, &request.session_id).await?;
    let model = session
        .get_model()
        .await
        .ok_or_else(|| RpcError::invalid_params("Session has no configured model"))?;
    let mut engines = server.session_engines.write().await;
    let handle = engines
        .entry(request.session_id.0.clone())
        .or_insert_with(|| {
            SessionEngine::spawn(
                server.engine_services(),
                session.clone(),
                model.model_id.clone(),
                "general".to_string(),
            )
        })
        .clone();
    if handle.running.load(Ordering::Relaxed) {
        return Err(RpcError::new(
            BUSY,
            "Session is processing another interaction",
        ));
    }
    drop(engines);
    let run_id = RunId(uuid::Uuid::new_v4().to_string());
    sqlx::query("INSERT INTO rpc_runs (id, session_id, request_key, request_json, state_json) VALUES (?, ?, ?, ?, ?)")
        .bind(&run_id.0).bind(&request.session_id.0).bind(&request.request_key).bind(request_json)
        .bind(serde_json::to_string(&RunState::Queued).map_err(internal)?).execute(server.db.pool()).await.map_err(internal)?;
    let control = Control {
        cancel: server.rpc.shutdown.child_token(),
        session_id: request.session_id.clone(),
        sequence: Arc::new(AtomicU64::new(0)),
    };
    server
        .rpc
        .controls
        .lock()
        .await
        .insert(run_id.clone(), control.clone());
    let result = StartRunResult {
        run_id: run_id.clone(),
        session_id: request.session_id.clone(),
    };
    let host = server.clone();
    let mut tasks = server.rpc.tasks.lock().await;
    while let Some(result) = tasks.try_join_next() {
        if let Err(error) = result {
            log::error!("RPC task failed: {error}");
        }
    }
    tasks.spawn(async move {
        let _permit = permit;
        let (completion_tx, mut completion_rx) = oneshot::channel();
        let result = std::panic::AssertUnwindSafe(execute(
            &host,
            &run_id,
            &control,
            &session,
            handle,
            request,
            deadline,
            completion_tx,
            &mut completion_rx,
        ))
        .catch_unwind()
        .await;
        let state = match result {
            Ok(Ok(state)) => state,
            Ok(Err(error)) => RunState::Failed { error },
            Err(_) => {
                control.cancel.cancel();
                // Even an observer panic must not publish a terminal state
                // before the actor has finished its tool/process cleanup.
                if matches!(
                    completion_rx.try_recv(),
                    Err(oneshot::error::TryRecvError::Empty)
                ) {
                    if let Err(error) = completion_rx.await {
                        log::error!("RPC actor cleanup acknowledgement failed: {error}");
                    }
                }
                RunState::Failed {
                    error: RpcError::internal(),
                }
            }
        };
        // Serialize the final state against runs.cancel so Cancelling cannot
        // overwrite a terminal result after cleanup.
        let mut controls = host.rpc.controls.lock().await;
        if let Err(error) = set_state(&host, &run_id, &control, &state).await {
            log::error!("Failed to persist RPC terminal state: {error}");
        }
        controls.remove(&run_id);
    });
    Ok(result)
}

async fn load_session(server: &Server, id: &SessionId) -> Result<Arc<SessionManager>, RpcError> {
    if let Some(session) = server.sessions.read().await.get(&id.0).cloned() {
        return Ok(session);
    }
    let cwd = std::env::current_dir().map_err(internal)?;
    let session = Arc::new(
        SessionManager::create(server.db.pool().clone().into(), &cwd, Some(&id.0), None)
            .with_read_pool(server.db.read_pool().clone().into()),
    );
    session.load_from_db().await.map_err(internal)?;
    let mut sessions = server.sessions.write().await;
    Ok(sessions.entry(id.0.clone()).or_insert(session).clone())
}

#[allow(clippy::too_many_arguments)] // One supervised execution owns the actor acknowledgement.
async fn execute(
    server: &Server,
    run: &RunId,
    control: &Control,
    session: &Arc<SessionManager>,
    handle: super::super::session_engine::SessionEngineHandle,
    request: StartRunParams,
    deadline: Duration,
    finished_tx: oneshot::Sender<()>,
    finished: &mut oneshot::Receiver<()>,
) -> Result<RunState, RpcError> {
    {
        let _controls = server.rpc.controls.lock().await;
        if control.cancel.is_cancelled() {
            return Ok(RunState::Cancelled);
        }
        set_state(server, run, control, &RunState::Running).await?;
    }
    let (tx, mut rx) = mpsc::unbounded_channel();
    let session_cancel = handle.cancel_token.clone();
    let context = session.build_model_context().await;
    handle
        .prompt_tx
        .send(PromptRequest {
            completion: Some(finished_tx),
            content: request.prompt,
            history: context.messages,
            compacted_summary: context.summary.map(|summary| summary.text),
            tx,
            cancel_token: control.cancel.clone(),
            attachments: None,
            supports_vision: false,
            mode: PromptMode::FollowUp,
            instructions: None,
        })
        .map_err(|_| RpcError::internal())?;
    let sleep = tokio::time::sleep(deadline);
    tokio::pin!(sleep);
    let mut observation = Observation::default();
    let mut stop = Stop::Waiting;
    loop {
        tokio::select! {
            biased;
            result = &mut *finished => {
                result.map_err(|_| RpcError::internal())?;
                // The actor acknowledges only after event persistence/cleanup.
                while let Ok(message) = rx.try_recv() { observation.observe(server, run, control, message).await; }
                break;
            }
            _ = &mut sleep, if matches!(stop, Stop::Waiting) => {
                stop = Stop::Deadline;
                control.cancel.cancel();
            }
            _ = session_cancel.cancelled(), if !control.cancel.is_cancelled() => {
                control.cancel.cancel();
            }
            message = rx.recv() => {
                match message {
                    Some(message) => observation.observe(server, run, control, message).await,
                    None => {
                        // The acknowledgement, rather than channel EOF, proves
                        // cleanup. Do not repeatedly poll a closed channel.
                        (&mut *finished).await.map_err(|_| RpcError::internal())?;
                        break;
                    }
                }
            }
        }
    }
    match stop {
        Stop::Deadline => Ok(RunState::Failed {
            error: RpcError::new(
                DEADLINE_EXCEEDED,
                "Run deadline exceeded; cleanup completed",
            ),
        }),
        Stop::Waiting => match observation.outcome {
            Outcome::Failed(error) => Ok(RunState::Failed { error }),
            Outcome::Interrupted => Ok(RunState::Cancelled),
            Outcome::Pending | Outcome::Completed(_) if control.cancel.is_cancelled() => {
                Ok(RunState::Cancelled)
            }
            Outcome::Completed(usage) => Ok(RunState::Succeeded {
                output: observation.output,
                usage,
            }),
            Outcome::Pending => Err(RpcError::new(
                PROVIDER_FAILED,
                "Interaction ended without completion",
            )),
        },
    }
}

enum Stop {
    Waiting,
    Deadline,
}

#[derive(Default)]
struct Observation {
    output: String,
    outcome: Outcome,
}

#[derive(Default)]
enum Outcome {
    #[default]
    Pending,
    Completed(Usage),
    Failed(RpcError),
    Interrupted,
}

impl Observation {
    async fn observe(
        &mut self,
        server: &Server,
        run: &RunId,
        control: &Control,
        message: ServerMessage,
    ) {
        // Existing desktop subscribers still see execution for these sessions.
        if let Some(subscribers) = server
            .subscriber_map
            .read()
            .await
            .get(&control.session_id.0)
        {
            for tx in subscribers {
                let _ = tx.send(message.clone());
            }
        }
        let event = match message {
            ServerMessage::MessageChunk { content, .. } => {
                Some(RunEventKind::Text { text: content })
            }
            ServerMessage::EntryPersisted {
                role: ri_sdk::message::MessageRole::Assistant,
                content,
                ..
            } => {
                if content.len() > 1024 * 1024 {
                    self.outcome = Outcome::Failed(RpcError::new(
                        PROVIDER_FAILED,
                        "Run output exceeds capture limit",
                    ));
                    control.cancel.cancel();
                } else {
                    self.output = content;
                }
                None
            }
            ServerMessage::InteractionComplete { usage, .. } => {
                if !matches!(self.outcome, Outcome::Failed(_)) {
                    self.outcome = Outcome::Completed(Usage {
                        prompt_tokens: usage.prompt_tokens,
                        completion_tokens: usage.completion_tokens,
                        total_tokens: usage.total_tokens,
                        cache_hit_tokens: usage.cache_hit_tokens,
                        cache_miss_tokens: usage.cache_miss_tokens,
                    });
                }
                None
            }
            ServerMessage::InteractionInterrupted => {
                self.outcome = Outcome::Interrupted;
                None
            }
            ServerMessage::Error { code, .. } => {
                // Detailed internal errors may contain provider bodies/paths;
                // return a stable failure code without exposing credentials.
                self.outcome = Outcome::Failed(RpcError::new(
                    PROVIDER_FAILED,
                    format!("Interaction failed: {code:?}"),
                ));
                None
            }
            ServerMessage::ToolCall { call_id, name, .. } => {
                Some(RunEventKind::ToolStarted { call_id, name })
            }
            ServerMessage::ToolProgress {
                call_id,
                output_chunk,
                ..
            } => Some(RunEventKind::ToolProgress {
                call_id,
                text: output_chunk,
            }),
            ServerMessage::ToolResult { call_id, .. } => {
                Some(RunEventKind::ToolFinished { call_id })
            }
            _ => None, // UI/history notifications have no corresponding run event.
        };
        if let Some(event) = event {
            publish(server, run, control, event);
        }
    }
}

fn publish(server: &Server, run: &RunId, control: &Control, event: RunEventKind) {
    let event = RunEvent {
        run_id: run.clone(),
        session_id: control.session_id.clone(),
        sequence: control.sequence.fetch_add(1, Ordering::Relaxed) + 1,
        event,
    };
    // Runs continue without subscribers; final state is always in the DB.
    let _ = server.rpc.events.send(event);
}

async fn set_state(
    server: &Server,
    run: &RunId,
    control: &Control,
    state: &RunState,
) -> Result<(), RpcError> {
    sqlx::query("UPDATE rpc_runs SET state_json = ? WHERE id = ?")
        .bind(serde_json::to_string(state).map_err(internal)?)
        .bind(&run.0)
        .execute(server.db.pool())
        .await
        .map_err(internal)?;
    publish(
        server,
        run,
        control,
        RunEventKind::State {
            state: state.clone(),
        },
    );
    Ok(())
}
