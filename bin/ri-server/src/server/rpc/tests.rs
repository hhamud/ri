use super::super::Server;
use crate::server::db::session::SessionRepository;
use axum::{extract::State, response::IntoResponse, routing::post, Json, Router};
use futures::{SinkExt, StreamExt};
use ri_sdk::client::rpc::{self as client_rpc, RpcClient};
use ri_sdk::protocol::{rpc::*, ClientMessage, PromptMode, ServerMessage};
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{net::TcpListener, sync::oneshot};
use tokio_tungstenite::{connect_async, tungstenite::Message};

type Seen = Arc<Mutex<Vec<ri_engine::api_types::ChatCompletionRequest>>>;

const TEST_BUDGET: Duration = Duration::from_secs(60);

async fn bounded(body: impl std::future::Future<Output = ()>) {
    tokio::time::timeout(TEST_BUDGET, body)
        .await
        .expect("RPC test exceeded its 60s budget: a component is hanging");
}

fn loopback_available(test: &str) -> bool {
    match std::net::TcpListener::bind("127.0.0.1:0") {
        Ok(listener) => {
            drop(listener);
            true
        }
        Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => {
            eprintln!("skipping {test}: loopback unavailable: {error}");
            false
        }
        Err(error) => panic!("could not verify loopback: {error}"),
    }
}

async fn provider(
    State(seen): State<Seen>,
    Json(body): Json<ri_engine::api_types::ChatCompletionRequest>,
) -> axum::response::Response {
    let system = body
        .messages
        .first()
        .map(|m| ri_engine::chatgpt::message_text(&m.content))
        .unwrap_or_default();
    let user = body
        .messages
        .last()
        .map(|m| ri_engine::chatgpt::message_text(&m.content))
        .unwrap_or_default();
    seen.lock().unwrap().push(body);
    if user.contains("blocked") {
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
    if user == "slow" {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    if let Some(ms) = user.strip_prefix("delay:") {
        if let Ok(ms) = ms.parse::<u64>() {
            tokio::time::sleep(Duration::from_millis(ms)).await;
        }
    }
    if user == "bad" {
        return (
            axum::http::StatusCode::FORBIDDEN,
            r#"{"error":{"message":"private-provider-detail"}}"#,
        )
            .into_response();
    }
    let output = if system == ri_engine::title::INSTRUCTION {
        " \"Restore titles from the model\" \n".to_string()
    } else {
        format!("answer:{user}")
    };
    #[derive(serde::Serialize)]
    struct Delta<'a> {
        content: &'a str,
    }
    #[derive(serde::Serialize)]
    struct Choice<'a> {
        index: u32,
        delta: Delta<'a>,
        finish_reason: &'a str,
    }
    #[derive(serde::Serialize)]
    struct Chunk<'a> {
        choices: Vec<Choice<'a>>,
        usage: Tokens,
    }
    #[derive(serde::Serialize)]
    struct Tokens {
        prompt_tokens: u32,
        completion_tokens: u32,
        total_tokens: u32,
        prompt_cache_hit_tokens: u32,
    }
    let chunk = Chunk {
        choices: vec![Choice {
            index: 0,
            delta: Delta { content: &output },
            finish_reason: if user == "length" { "length" } else { "stop" },
        }],
        usage: Tokens {
            prompt_tokens: 10,
            completion_tokens: 3,
            total_tokens: 13,
            prompt_cache_hit_tokens: 2,
        },
    };
    let data = if user == "incomplete" {
        r#"{"choices":[{"delta":{"content":"partial"}}]}"#.to_string()
    } else {
        serde_json::to_string(&chunk).unwrap()
    };
    (
        [(axum::http::header::CONTENT_TYPE, "text/event-stream")],
        format!("data: {data}\n\ndata: [DONE]\n\n"),
    )
        .into_response()
}

struct World {
    server: Server,
    url: String,
    seen: Seen,
    client: RpcClient,
    stop: oneshot::Sender<()>,
    task: tokio::task::JoinHandle<anyhow::Result<()>>,
    provider_stop: oneshot::Sender<()>,
    provider_task: tokio::task::JoinHandle<std::io::Result<()>>,
    _dir: tempfile::TempDir,
}

impl World {
    async fn open() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let seen: Seen = Arc::new(Mutex::new(Vec::new()));
        let provider_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let provider_url = format!("http://{}/v1", provider_listener.local_addr().unwrap());
        let (provider_stop, stopped) = oneshot::channel();
        let app = Router::new()
            .route("/v1/chat/completions", post(provider))
            .with_state(seen.clone());
        let provider_task = tokio::spawn(async move {
            axum::serve(provider_listener, app)
                .with_graceful_shutdown(async {
                    let _ = stopped.await;
                })
                .await
        });
        let config = ri_sdk::ServerConfig {
            auth_token: Some("test-auth".to_string()),
            model: ri_sdk::ModelConfig {
                api_url: provider_url.clone(),
                model: "test-model".to_string(),
                api_key: Some("test-provider-secret".to_string()),
                ..Default::default()
            },
            ..Default::default()
        };
        let mut server = Server::new_with_database(config, dir.path().join("ri.db"))
            .await
            .unwrap();
        server.tool_registry = Arc::new(ri_sdk::ToolRegistry::new());
        sqlx::query("INSERT INTO providers (name, api_url, api_key, category) VALUES ('fixture', ?, 'test-provider-secret', 'llm')")
            .bind(provider_url).execute(server.db.pool()).await.unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}", listener.local_addr().unwrap());
        let host = server.clone();
        let (stop, stopped) = oneshot::channel();
        let task = tokio::spawn(host.serve_with_shutdown(listener, async {
            let _ = stopped.await;
        }));
        let client = RpcClient::connect(client_rpc::Config::new(format!(
            "{url}/v2/rpc?token=test-auth"
        )))
        .await
        .unwrap();
        Self {
            server,
            url,
            seen,
            client,
            stop,
            task,
            provider_stop,
            provider_task,
            _dir: dir,
        }
    }

    async fn session(&self) -> SessionId {
        self.client
            .create_session(&CreateSessionParams {
                workspace_id: "general".to_string(),
                selection: selection(),
            })
            .await
            .unwrap()
            .session_id
    }

    async fn finished(&self, id: RunId) -> RunSnapshot {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let snapshot = self.client.get_run(id.clone()).await.unwrap();
                if snapshot.state.is_terminal() {
                    return snapshot;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap()
    }

    async fn close(self) {
        self.client.close().await.unwrap();
        self.stop.send(()).unwrap();
        tokio::time::timeout(Duration::from_secs(5), self.task)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        self.provider_stop.send(()).unwrap();
        tokio::time::timeout(Duration::from_secs(5), self.provider_task)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
    }
}

fn selection() -> ModelSelection {
    ModelSelection {
        provider: Some("fixture".to_string()),
        model: Some("test-model".to_string()),
    }
}

fn complete(user: &str) -> CompleteParams {
    CompleteParams {
        system: "system instructions".to_string(),
        user: user.to_string(),
        selection: selection(),
        max_output_tokens: Some(64),
        thinking: Some(Thinking::Low),
        timeout_secs: Some(5),
    }
}

#[tokio::test]
async fn completions_multiplex_preserve_inputs_and_record_usage() {
    bounded(async {
        let world = World::open().await;
        let slow = complete("slow");
        let fast = complete("fast");
        let (a, b) = tokio::join!(world.client.complete(&slow), world.client.complete(&fast));
        let a = a.unwrap();
        let b = b.unwrap();
        assert_eq!(a.text, "answer:slow");
        assert_eq!(b.text, "answer:fast");
        assert_eq!(a.usage.as_ref().unwrap().total_tokens, 13);
        assert_eq!(a.usage.as_ref().unwrap().cache_miss_tokens, 8);
        assert_eq!(a.provider, "fixture");
        assert_eq!(a.finish_reason, FinishReason::Stop);
        {
            let seen = world.seen.lock().unwrap();
            assert_eq!(seen.len(), 2);
            for body in seen.iter() {
                assert!(body.tools.is_none());
                assert_eq!(body.max_tokens, Some(64));
                assert_eq!(
                    ri_engine::chatgpt::message_text(&body.messages[0].content),
                    "system instructions"
                );
            }
        }
        let count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM usage_records WHERE session_id = 'rpc-completion'",
        )
        .fetch_one(world.server.db.pool())
        .await
        .unwrap();
        assert_eq!(count, 2);
        assert_eq!(
            world
                .client
                .complete(&complete("length"))
                .await
                .unwrap()
                .finish_reason,
            FinishReason::Length
        );
        let error = world
            .client
            .complete(&complete("incomplete"))
            .await
            .unwrap_err();
        assert!(matches!(
            error,
            client_rpc::Error::Remote(RpcError {
                code: PROVIDER_FAILED,
                ..
            })
        ));
        let error = world.client.complete(&complete("bad")).await.unwrap_err();
        assert!(!error.to_string().contains("private-provider-detail"));
        world.close().await;
    })
    .await;
}

#[tokio::test]
async fn server_deadlines_and_client_wait_timeouts_are_distinct() {
    bounded(async {
        let world = World::open().await;
        let mut request = complete("blocked");
        request.timeout_secs = Some(1);
        let result = world.client.complete(&request).await;
        assert!(matches!(
            result,
            Err(client_rpc::Error::Remote(RpcError {
                code: DEADLINE_EXCEEDED,
                ..
            }))
        ));
        let result = world
            .client
            .call_with_timeout::<Complete>(&complete("slow"), Duration::from_millis(1))
            .await;
        assert!(matches!(result, Err(client_rpc::Error::Timeout)));
        assert_eq!(
            world.client.complete(&complete("fast")).await.unwrap().text,
            "answer:fast"
        );
        world.close().await;
    })
    .await;
}

#[tokio::test]
async fn typed_completion_cancellation_reaches_the_server() {
    bounded(async {
        let world = World::open().await;
        let cancel = tokio_util::sync::CancellationToken::new();
        let request = complete("blocked");
        let operation = world.client.complete_cancellable(&request, &cancel);
        let cancellation = async {
            tokio::time::sleep(Duration::from_millis(30)).await;
            cancel.cancel();
        };
        let (result, ()) = tokio::time::timeout(Duration::from_secs(1), async {
            tokio::join!(operation, cancellation)
        })
        .await
        .unwrap();
        assert!(matches!(
            result,
            Err(client_rpc::Error::Remote(RpcError {
                code: CANCELLED,
                ..
            }))
        ));
        assert_eq!(
            world.client.complete(&complete("fast")).await.unwrap().text,
            "answer:fast"
        );
        world.close().await;
    })
    .await;
}

#[tokio::test]
async fn run_identity_survives_disconnect_and_repeated_start() {
    bounded(async {
        let world = World::open().await;
        let session = world.session().await;
        let request = StartRunParams {
            session_id: session.clone(),
            prompt: "slow".to_string(),
            request_key: Some("tick-1".to_string()),
            timeout_secs: Some(5),
        };
        let origin = RpcClient::connect(client_rpc::Config::new(format!(
            "{}/v2/rpc?token=test-auth",
            world.url
        )))
        .await
        .unwrap();
        let run = origin.start_run(&request).await.unwrap();
        origin.close().await.unwrap();
        let repeated = world.client.start_run(&request).await.unwrap();
        assert_eq!(run.run_id, repeated.run_id);
        let different = StartRunParams {
            prompt: "different".to_string(),
            ..request
        };
        assert!(matches!(
            world.client.start_run(&different).await,
            Err(client_rpc::Error::Remote(RpcError { code: CONFLICT, .. }))
        ));
        let separate = RpcClient::connect(client_rpc::Config::new(format!(
            "{}/v2/rpc?token=test-auth",
            world.url
        )))
        .await
        .unwrap();
        separate.close().await.unwrap();
        let snapshot = world.finished(run.run_id.clone()).await;
        match snapshot.state {
            RunState::Succeeded { output, usage } => {
                assert_eq!(output, "answer:slow");
                assert_eq!(usage.total_tokens, 13);
            }
            other => panic!("unexpected state {other:?}"),
        }
        assert!(world
            .client
            .subscribe(run.run_id)
            .await
            .unwrap()
            .run
            .state
            .is_terminal());
        let rows: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM messages WHERE session_id = ? AND role = 'assistant'",
        )
        .bind(session.0)
        .fetch_one(world.server.db.pool())
        .await
        .unwrap();
        assert_eq!(rows, 1);
        world.close().await;
    })
    .await;
}

#[tokio::test]
async fn cancellation_targets_one_run_and_allows_next_run_after_cleanup() {
    bounded(async {
        let world = World::open().await;
        let a = world.session().await;
        let b = world.session().await;
        let cancelled = world
            .client
            .start_run(&StartRunParams {
                session_id: a.clone(),
                prompt: "blocked".to_string(),
                request_key: None,
                timeout_secs: Some(5),
            })
            .await
            .unwrap();
        let normal = world
            .client
            .start_run(&StartRunParams {
                session_id: b,
                prompt: "fast".to_string(),
                request_key: None,
                timeout_secs: Some(5),
            })
            .await
            .unwrap();
        world
            .client
            .cancel_run(cancelled.run_id.clone())
            .await
            .unwrap();
        assert!(matches!(
            world.finished(cancelled.run_id).await.state,
            RunState::Cancelled
        ));
        assert!(matches!(
            world.finished(normal.run_id).await.state,
            RunState::Succeeded { .. }
        ));
        let next = world
            .client
            .start_run(&StartRunParams {
                session_id: a,
                prompt: "fast".to_string(),
                request_key: None,
                timeout_secs: Some(5),
            })
            .await
            .unwrap();
        assert!(matches!(
            world.finished(next.run_id).await.state,
            RunState::Succeeded { .. }
        ));
        world.close().await;
    })
    .await;
}

#[tokio::test]
async fn restart_preserves_results_and_marks_unfinished_runs_interrupted() {
    bounded(async {
        let world = World::open().await;
        let session = world.session().await;
        for (id, state) in [
            ("unfinished", RunState::Running),
            (
                "completed",
                RunState::Succeeded {
                    output: "saved".to_string(),
                    usage: Usage::default(),
                },
            ),
        ] {
            sqlx::query("INSERT INTO rpc_runs (id, session_id, request_json, state_json) VALUES (?, ?, '{}', ?)")
                .bind(id).bind(&session.0).bind(serde_json::to_string(&state).unwrap()).execute(world.server.db.pool()).await.unwrap();
        }
        let runtime = super::Runtime::new(&world.server.db, 20).await.unwrap();
        assert!(matches!(
            world
                .client
                .get_run(RunId("unfinished".to_string()))
                .await
                .unwrap()
                .state,
            RunState::Interrupted
        ));
        assert!(matches!(
            world
                .client
                .get_run(RunId("completed".to_string()))
                .await
                .unwrap()
                .state,
            RunState::Succeeded { .. }
        ));
        runtime.shutdown().await;
        world.close().await;
    })
    .await;
}

#[tokio::test]
async fn authentication_and_schema_require_a_token() {
    bounded(async {
        let world = World::open().await;
        assert!(connect_async(format!("{}/v2/rpc", world.url))
            .await
            .is_err());
        let http = world.url.replacen("ws://", "http://", 1);
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        assert_eq!(
            client
                .get(format!("{http}/v2/rpc/schema"))
                .send()
                .await
                .unwrap()
                .status(),
            reqwest::StatusCode::UNAUTHORIZED
        );
        let schemas: Vec<MethodSchema> = client
            .get(format!("{http}/v2/rpc/schema?token=test-auth"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(schemas.iter().any(|schema| schema.name == Complete::NAME));
        for name in [
            AttachAppSession::NAME,
            SubmitAppPrompt::NAME,
            InterruptAppPrompt::NAME,
        ] {
            assert!(schemas.iter().any(|schema| schema.name == name));
        }
        world.close().await;
    })
    .await;
}

#[tokio::test]
async fn wire_errors_batches_and_notifications_follow_json_rpc() {
    bounded(async {
        let world = World::open().await;
        let (mut socket, _) = connect_async(format!("{}/v2/rpc?token=test-auth", world.url))
            .await
            .unwrap();
        async fn exchange(
            socket: &mut tokio_tungstenite::WebSocketStream<
                tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
            >,
            text: &str,
        ) -> String {
            socket.send(Message::Text(text.to_string())).await.unwrap();
            socket.next().await.unwrap().unwrap().into_text().unwrap()
        }
        let raw = exchange(&mut socket, "{").await;
        assert!(matches!(
            serde_json::from_str::<Response<Empty>>(&raw).unwrap(),
            Response::Failure(Failure {
                error: RpcError { code: -32700, .. },
                ..
            })
        ));
        let raw = exchange(
            &mut socket,
            r#"{"jsonrpc":"2.0","id":1,"method":"runs.get","params":{"run_id":"x"}}"#,
        )
        .await;
        assert!(raw.contains("-32001"));
        let raw = exchange(&mut socket, r#"{"jsonrpc":"2.0","id":null,"method":"system.initialize","params":{"protocol_version":1}}"#).await;
        assert!(matches!(
            serde_json::from_str::<Response<InitializeResult>>(&raw).unwrap(),
            Response::Success(Success {
                id: RequestId::Null,
                ..
            })
        ));
        let raw = exchange(&mut socket, r#"[{"jsonrpc":"2.0","method":"unknown"},{"jsonrpc":"2.0","id":"unknown","method":"unknown"},{"jsonrpc":"2.0","id":3,"method":"runs.get","params":{"bad":1}}]"#).await;
        let responses: Vec<Response<Empty>> = serde_json::from_str(&raw).unwrap();
        assert_eq!(responses.len(), 2);
        let codes: Vec<_> = responses
            .into_iter()
            .map(|response| match response {
                Response::Failure(failure) => failure.error.code,
                _ => panic!("expected failure"),
            })
            .collect();
        assert!(codes.contains(&-32601));
        assert!(codes.contains(&-32602));
        socket.close(None).await.unwrap();
        world.close().await;
    })
    .await;
}

#[tokio::test]
async fn responses_route_by_request_id_not_arrival_order() {
    bounded(async {
        let world = World::open().await;
        let prompts = [
            "delay:80", "delay:70", "delay:60", "delay:50", "delay:40", "delay:30",
        ];
        let calls: Vec<CompleteParams> = prompts.iter().map(|user| complete(user)).collect();
        let results =
            futures::future::join_all(calls.iter().map(|call| world.client.complete(call))).await;
        for (prompt, result) in prompts.iter().zip(results) {
            assert_eq!(result.unwrap().text, format!("answer:{prompt}"));
        }
        world.close().await;
    })
    .await;
}

#[tokio::test]
async fn explicit_targeting_and_creation_failures_map_to_rpc_errors() {
    bounded(async {
        let world = World::open().await;
        assert!(matches!(
            world
                .client
                .start_run(&StartRunParams {
                    session_id: SessionId("missing".to_string()),
                    prompt: "x".to_string(),
                    request_key: None,
                    timeout_secs: Some(5),
                })
                .await,
            Err(client_rpc::Error::Remote(RpcError {
                code: NOT_FOUND,
                ..
            }))
        ));
        assert!(matches!(
            world
                .client
                .create_session(&CreateSessionParams {
                    workspace_id: "missing".to_string(),
                    selection: selection(),
                })
                .await,
            Err(client_rpc::Error::Remote(RpcError {
                code: NOT_FOUND,
                ..
            }))
        ));
        let dir = tempfile::tempdir().unwrap();
        let unborn = dir.path().join("unborn");
        std::fs::create_dir(&unborn).unwrap();
        let initialized = std::process::Command::new("git")
            .args(["init", "-b", "main"])
            .current_dir(&unborn)
            .output()
            .unwrap();
        assert!(initialized.status.success(), "git init must be available");
        let store = crate::workspaces::WorkspaceStore::new(
            world.server.db.pool().clone(),
            dir.path().join("workspaces"),
        );
        let workspace = store
            .workspaces()
            .create_at_path(unborn.to_str().unwrap(), None)
            .await
            .unwrap();
        assert!(matches!(
            world
                .client
                .create_session(&CreateSessionParams {
                    workspace_id: workspace.id.clone(),
                    selection: selection(),
                })
                .await,
            Err(client_rpc::Error::Remote(RpcError { code: -32602, .. }))
        ));
        let archived = world.session().await;
        sqlx::query("UPDATE sessions SET archived_at = datetime('now') WHERE id = ?")
            .bind(&archived.0)
            .execute(world.server.db.pool())
            .await
            .unwrap();
        assert!(matches!(
            world
                .client
                .start_run(&StartRunParams {
                    session_id: archived,
                    prompt: "x".to_string(),
                    request_key: None,
                    timeout_secs: Some(5),
                })
                .await,
            Err(client_rpc::Error::Remote(RpcError {
                code: NOT_FOUND,
                ..
            }))
        ));
        let busy = world.session().await;
        let held = world
            .client
            .start_run(&StartRunParams {
                session_id: busy.clone(),
                prompt: "blocked".to_string(),
                request_key: None,
                timeout_secs: Some(5),
            })
            .await
            .unwrap();
        assert!(matches!(
            world
                .client
                .start_run(&StartRunParams {
                    session_id: busy,
                    prompt: "x".to_string(),
                    request_key: None,
                    timeout_secs: Some(5),
                })
                .await,
            Err(client_rpc::Error::Remote(RpcError { code: BUSY, .. }))
        ));
        world.finished(held.run_id).await;
        world.close().await;
    })
    .await;
}

#[tokio::test]
async fn subscriptions_deliver_until_unsubscribed_and_name_missing_runs() {
    bounded(async {
        let world = World::open().await;
        assert!(matches!(
            world.client.subscribe(RunId("missing".to_string())).await,
            Err(client_rpc::Error::Remote(RpcError {
                code: NOT_FOUND,
                ..
            }))
        ));
        let mut events = world.client.events();
        let session = world.session().await;
        let run = world
            .client
            .start_run(&StartRunParams {
                session_id: session,
                prompt: "slow".to_string(),
                request_key: None,
                timeout_secs: Some(5),
            })
            .await
            .unwrap();
        let snapshot = world
            .client
            .subscribe(run.run_id.clone())
            .await
            .unwrap()
            .run;
        if !snapshot.state.is_terminal() {
            let reached = tokio::time::timeout(Duration::from_secs(5), async {
                loop {
                    match events.recv().await {
                        Ok(client_rpc::Event::Run(event)) if event.run_id == run.run_id => {
                            if let RunEventKind::State { state } = event.event {
                                if state.is_terminal() {
                                    return;
                                }
                            }
                        }
                        Ok(_) => {}
                        Err(error) => panic!("event stream ended before terminal: {error}"),
                    }
                }
            })
            .await;
            assert!(reached.is_ok(), "a subscribed run must deliver its state");
        }
        world.client.unsubscribe(run.run_id.clone()).await.unwrap();
        let second = world
            .client
            .start_run(&StartRunParams {
                session_id: world.session().await,
                prompt: "fast".to_string(),
                request_key: None,
                timeout_secs: Some(5),
            })
            .await
            .unwrap();
        let leaked = tokio::time::timeout(Duration::from_millis(300), async {
            loop {
                match events.recv().await {
                    Ok(client_rpc::Event::Run(event)) if event.run_id == second.run_id => return,
                    Ok(_) => {}
                    Err(_) => return,
                }
            }
        })
        .await;
        assert!(
            leaked.is_err(),
            "an unsubscribed run must not deliver events"
        );
        world.finished(second.run_id).await;
        world.close().await;
    })
    .await;
}

#[tokio::test]
async fn the_application_bridge_lists_sessions_created_over_rpc() {
    bounded(async {
        let world = World::open().await;
        let created = world.session().await;
        let mut app = world
            .client
            .take_app_events()
            .await
            .expect("one application event stream per connection");
        world
            .client
            .command(&ClientMessage::GetSessions)
            .await
            .unwrap();
        let seen = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if let Some(ServerMessage::SessionsList { sessions }) = app.recv().await {
                    if sessions
                        .iter()
                        .any(|session| session.session_id == created.0)
                    {
                        return;
                    }
                }
            }
        })
        .await;
        assert!(
            seen.is_ok(),
            "a session created over RPC must be listed by the application bridge"
        );
        world.close().await;
    })
    .await;
}

async fn submit_prompt(
    world: &World,
    app: &mut tokio::sync::mpsc::UnboundedReceiver<ServerMessage>,
    session: &SessionId,
    content: &str,
) {
    world
        .client
        .command(&ClientMessage::Prompt {
            content: content.to_string(),
            session_id: Some(session.0.clone()),
            attachments: None,
            mode: PromptMode::FollowUp,
        })
        .await
        .unwrap();
    let finished = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match app.recv().await {
                Some(ServerMessage::InteractionComplete { .. }) => return true,
                Some(_) => {}
                None => return false,
            }
        }
    })
    .await
    .expect("the turn must finish inside the test budget");
    assert!(finished, "the application event stream ended early");
}

async fn wait_for_stored_title(world: &World, session: &SessionId) -> String {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match world.server.db.session_title(&session.0).await {
                Ok(Some(title)) if !title.trim().is_empty() => return title,
                _ => tokio::time::sleep(Duration::from_millis(10)).await,
            }
        }
    })
    .await
    .expect("the model must supply a title")
}

async fn wait_for_listed_title(
    app: &mut tokio::sync::mpsc::UnboundedReceiver<ServerMessage>,
    session: &SessionId,
) -> String {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some(ServerMessage::SessionsList { sessions }) = app.recv().await {
                if let Some(listed) = sessions
                    .iter()
                    .find(|listed| listed.session_id == session.0)
                {
                    if !listed.name.is_empty() && listed.name != "Untitled" {
                        return listed.name.clone();
                    }
                }
            }
        }
    })
    .await
    .expect("the generated title must reach the session list")
}

#[tokio::test]
async fn the_initial_prompt_titles_the_session_with_the_current_model_without_thinking() {
    bounded(async {
        if !loopback_available("the_initial_prompt_titles_the_session") {
            return;
        }
        let world = World::open().await;
        let session = world
            .client
            .create_session(&CreateSessionParams {
                workspace_id: "general".to_string(),
                selection: ModelSelection {
                    provider: Some("fixture".to_string()),
                    model: Some("session-model".to_string()),
                },
            })
            .await
            .unwrap()
            .session_id;
        let mut app = world.client.take_app_events().await.unwrap();
        world
            .client
            .command(&ClientMessage::AttachSession {
                session_id: Some(session.0.clone()),
            })
            .await
            .unwrap();

        let first = "Fix the parser crash when paths contain emoji";
        submit_prompt(&world, &mut app, &session, first).await;
        assert_eq!(
            wait_for_stored_title(&world, &session).await,
            "Restore titles from the model"
        );
        world
            .client
            .command(&ClientMessage::GetSessions)
            .await
            .unwrap();
        assert_eq!(
            wait_for_listed_title(&mut app, &session).await,
            "Restore titles from the model"
        );

        submit_prompt(&world, &mut app, &session, "Now add a regression test").await;

        {
            let seen = world.seen.lock().unwrap();
            let title_requests: Vec<_> = seen
                .iter()
                .filter(|body| {
                    body.messages
                        .first()
                        .map(|message| ri_engine::chatgpt::message_text(&message.content))
                        .is_some_and(|system| system == ri_engine::title::INSTRUCTION)
                })
                .collect();
            assert_eq!(
                title_requests.len(),
                1,
                "a session that already has a title must not ask for another one"
            );
            let title = title_requests[0];
            assert_eq!(title.model, "session-model");
            assert!(
                title.reasoning_effort.is_none(),
                "the title request must not ask the model to think: {:?}",
                title.reasoning_effort
            );
            assert_eq!(title.max_tokens, Some(64));
            assert_eq!(title.messages.len(), 2, "the title sees only the prompt");
            assert_eq!(
                ri_engine::chatgpt::message_text(&title.messages[1].content),
                first
            );
            let turn = seen
                .iter()
                .find(|body| {
                    let system = body
                        .messages
                        .first()
                        .map(|message| ri_engine::chatgpt::message_text(&message.content));
                    let user = body
                        .messages
                        .last()
                        .map(|message| ri_engine::chatgpt::message_text(&message.content));
                    system.as_deref() != Some(ri_engine::title::INSTRUCTION)
                        && user.as_deref() == Some(first)
                })
                .expect("the turn itself must reach the provider");
            assert_eq!(
                turn.reasoning_effort.as_deref(),
                Some("high"),
                "the session's own turns keep their thinking level"
            );
        }
        world.close().await;
    })
    .await;
}

async fn desktop_application_traffic(content: String, mode: PromptMode) {
    bounded(async {
        let world = World::open().await;
        let session = world.session().await;
        let mut app = world
            .client
            .take_app_events()
            .await
            .expect("one application event stream per connection");
        world
            .client
            .command(&ClientMessage::AttachSession {
                session_id: Some(session.0.clone()),
            })
            .await
            .unwrap();
        world
            .client
            .command(&ClientMessage::Prompt {
                content: content.clone(),
                session_id: Some(session.0.clone()),
                attachments: None,
                mode,
            })
            .await
            .unwrap();

        let mut streamed = String::new();
        let completed = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                match app.recv().await {
                    Some(ServerMessage::MessageChunk { content, .. }) => {
                        streamed.push_str(&content)
                    }
                    Some(ServerMessage::InteractionComplete { .. }) => return true,
                    Some(_) => {}
                    None => return false,
                }
            }
        })
        .await
        .expect("the desktop must receive its completion");
        assert!(completed, "the application event stream ended early");
        assert!(
            streamed.contains(&format!("answer:{content}")),
            "{streamed}"
        );
        world.client.interrupt_app_prompt().await.unwrap();
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                match app.recv().await {
                    Some(ServerMessage::InteractionInterrupted) => break,
                    Some(_) => {}
                    None => panic!("application event stream ended before interrupt"),
                }
            }
        })
        .await
        .expect("interrupt must reach the application state machine");
        world.close().await;
    })
    .await;
}

proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(16))]

    #[test]
    fn the_desktop_application_traffic_runs_over_rpc(content in "pbt:[a-zA-Z0-9 _]{1,48}", follow_up in proptest::bool::ANY) {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let mode = if follow_up { PromptMode::FollowUp } else { PromptMode::Steer };
        runtime.block_on(desktop_application_traffic(content, mode));
    }
}

#[tokio::test]
async fn large_application_payload_above_two_megabytes_succeeds() {
    bounded(async {
        let world = World::open().await;
        let mut app = world.client.take_app_events().await.unwrap();
        let big_b64 = "A".repeat(3 * 1024 * 1024);
        world
            .client
            .command(&ClientMessage::WorkspaceFileAction {
                action: ri_sdk::protocol::WorkspaceFileActionPayload::UploadWorkspaceFile {
                    workspace_id: "missing-workspace".to_string(),
                    path: None,
                    name: "large.bin".to_string(),
                    data_b64: big_b64,
                },
            })
            .await
            .expect("payload > 2 MiB must succeed without frame limit rejection");
        world
            .client
            .command(&ClientMessage::Ping)
            .await
            .expect("connection must remain open after >2 MiB frame");
        let got_pong = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                match app.recv().await {
                    Some(ServerMessage::Pong) => return true,
                    Some(_) => {}
                    None => return false,
                }
            }
        })
        .await
        .expect("pong after >2 MiB payload");
        assert!(got_pong);
        world.close().await;
    })
    .await;
}

#[tokio::test]
async fn new_session_while_another_session_is_running_stays_isolated() {
    bounded(async {
        let world = World::open().await;
        let session_a = world.session().await;
        let mut app = world.client.take_app_events().await.unwrap();

        world
            .client
            .command(&ClientMessage::AttachSession {
                session_id: Some(session_a.0.clone()),
            })
            .await
            .unwrap();
        world
            .client
            .command(&ClientMessage::Prompt {
                content: "delay:400".to_string(),
                session_id: Some(session_a.0.clone()),
                attachments: None,
                mode: PromptMode::Steer,
            })
            .await
            .unwrap();

        world
            .client
            .command(&ClientMessage::NewSession)
            .await
            .unwrap();

        let session_b = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                match app.recv().await {
                    Some(ServerMessage::Authenticated {
                        session_id,
                        history_replay_expected: true,
                        ..
                    }) if session_id != session_a.0 => break session_id,
                    Some(_) => {}
                    None => panic!("event stream ended before new session authenticated"),
                }
            }
        })
        .await
        .expect("NewSession must authenticate promptly while Session A is running");

        world
            .client
            .interrupt_app_session(session_b.clone())
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                match app.recv().await {
                    Some(ServerMessage::InteractionInterrupted) => break,
                    Some(_) => {}
                    None => panic!("event stream ended before interrupt ack"),
                }
            }
        })
        .await
        .expect("interrupt ack on Session B");

        world
            .client
            .command(&ClientMessage::Prompt {
                content: "hello-session-b".to_string(),
                session_id: Some(session_b.clone()),
                attachments: None,
                mode: PromptMode::Steer,
            })
            .await
            .unwrap();

        let mut chunks_a = String::new();
        let mut chunks_b = String::new();
        let mut done_a = false;
        let mut done_b = false;
        let mut saw_tagged_history_a = false;
        let mut saw_tagged_history_b = false;
        tokio::time::timeout(Duration::from_secs(5), async {
            while !(done_a && done_b) {
                match app.recv().await {
                    Some(ServerMessage::MessageChunk {
                        content,
                        session_id,
                        ..
                    }) => {
                        if session_id == session_a.0 {
                            chunks_a.push_str(&content);
                        } else if session_id == session_b {
                            chunks_b.push_str(&content);
                        }
                    }
                    Some(ServerMessage::HistoryBatch {
                        session_id: Some(sid),
                        ..
                    }) => {
                        if sid == session_a.0 {
                            saw_tagged_history_a = true;
                        } else if sid == session_b {
                            saw_tagged_history_b = true;
                        }
                    }
                    Some(ServerMessage::InteractionComplete {
                        session_id: Some(sid),
                        ..
                    }) => {
                        if sid == session_a.0 {
                            done_a = true;
                        } else if sid == session_b {
                            done_b = true;
                        }
                    }
                    Some(_) => {}
                    None => panic!("event stream ended before both sessions completed"),
                }
            }
        })
        .await
        .expect("both Session A and Session B must complete");

        assert!(
            chunks_a.contains("answer:delay:400"),
            "Session A must finish its ongoing turn unaffected: {chunks_a:?}"
        );
        assert!(
            !chunks_a.contains("hello-session-b"),
            "Session B's prompt must never be diverted to Session A: {chunks_a:?}"
        );
        assert!(
            chunks_b.contains("answer:hello-session-b"),
            "Session B must receive its own prompt response: {chunks_b:?}"
        );
        let _ = (saw_tagged_history_a, saw_tagged_history_b);

        world.close().await;
    })
    .await;
}

#[tokio::test]
async fn explicit_session_id_prompt_routes_even_when_attached_elsewhere_and_rejects_unknown() {
    bounded(async {
        let world = World::open().await;
        let session_a = world.session().await;
        let session_b = world.session().await;
        let mut app = world.client.take_app_events().await.unwrap();

        world
            .client
            .command(&ClientMessage::AttachSession {
                session_id: Some(session_a.0.clone()),
            })
            .await
            .unwrap();

        world
            .client
            .command(&ClientMessage::Prompt {
                content: "targeted-to-b".to_string(),
                session_id: Some(session_b.0.clone()),
                attachments: None,
                mode: PromptMode::Steer,
            })
            .await
            .unwrap();

        let mut chunks_a = String::new();
        let mut chunks_b = String::new();
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                match app.recv().await {
                    Some(ServerMessage::MessageChunk {
                        content,
                        session_id,
                        ..
                    }) => {
                        if session_id == session_a.0 {
                            chunks_a.push_str(&content);
                        } else if session_id == session_b.0 {
                            chunks_b.push_str(&content);
                        }
                    }
                    Some(ServerMessage::InteractionComplete {
                        session_id: Some(sid),
                        ..
                    }) if sid == session_b.0 => break,
                    Some(_) => {}
                    None => panic!("stream ended before targeted prompt completed"),
                }
            }
        })
        .await
        .expect("targeted prompt on Session B must complete");

        assert!(
            chunks_a.is_empty(),
            "Session A must not receive B's prompt: {chunks_a:?}"
        );
        assert!(
            chunks_b.contains("answer:targeted-to-b"),
            "Session B must receive its targeted prompt: {chunks_b:?}"
        );

        world
            .client
            .command(&ClientMessage::Prompt {
                content: "must-not-divert".to_string(),
                session_id: Some("does-not-exist-session".to_string()),
                attachments: None,
                mode: PromptMode::Steer,
            })
            .await
            .unwrap();

        let got_not_found = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                match app.recv().await {
                    Some(ServerMessage::Error {
                        code: ri_sdk::protocol::ErrorCode::SessionNotFound,
                        ..
                    }) => return true,
                    Some(ServerMessage::MessageChunk { session_id, .. })
                        if session_id == session_a.0 =>
                    {
                        panic!("unknown session_id prompt diverted into attached Session A!")
                    }
                    Some(_) => {}
                    None => return false,
                }
            }
        })
        .await
        .expect("missing session_id must emit SessionNotFound error");
        assert!(got_not_found);

        world.close().await;
    })
    .await;
}

#[derive(Debug, Clone)]
enum MultiSessionRpcOp {
    NewSession,
    Attach(usize),
    Prompt { idx: usize, delayed: bool },
    Interrupt(usize),
    UnknownSessionPrompt,
}

fn multi_session_rpc_op_strategy() -> impl proptest::strategy::Strategy<Value = MultiSessionRpcOp> {
    use proptest::prelude::*;
    prop_oneof![
        2 => Just(MultiSessionRpcOp::NewSession),
        2 => (0usize..6).prop_map(MultiSessionRpcOp::Attach),
        4 => ((0usize..6), any::<bool>()).prop_map(|(idx, delayed)| MultiSessionRpcOp::Prompt { idx, delayed }),
        1 => (0usize..6).prop_map(MultiSessionRpcOp::Interrupt),
        1 => Just(MultiSessionRpcOp::UnknownSessionPrompt),
    ]
}

async fn run_multi_session_rpc_sequence(ops: Vec<MultiSessionRpcOp>) {
    bounded(async {
        let world = World::open().await;
        let first = world.session().await.0;
        let mut app = world.client.take_app_events().await.unwrap();
        let mut sessions: Vec<String> = vec![first.clone()];
        let mut known_set: std::collections::HashSet<String> =
            [first.clone()].into_iter().collect();

        let mut prompt_owner: std::collections::HashMap<String, String> =
            std::collections::HashMap::new();
        let mut expected_prompts_by_session: std::collections::HashMap<String, Vec<String>> =
            std::collections::HashMap::new();
        let mut interrupted_sessions: std::collections::HashSet<String> =
            std::collections::HashSet::new();
        let mut expected_not_found: usize = 0;

        let mut chunks_by_session: std::collections::HashMap<String, String> =
            std::collections::HashMap::new();
        let mut not_found_count: usize = 0;

        let record_event = |msg: ServerMessage,
                            chunks: &mut std::collections::HashMap<String, String>,
                            not_found: &mut usize| {
            match msg {
                ServerMessage::MessageChunk {
                    content,
                    session_id,
                    ..
                } => {
                    chunks.entry(session_id).or_default().push_str(&content);
                }
                ServerMessage::Error {
                    code: ri_sdk::protocol::ErrorCode::SessionNotFound,
                    ..
                } => {
                    *not_found += 1;
                }
                _ => {}
            }
        };

        world
            .client
            .command(&ClientMessage::AttachSession {
                session_id: Some(first),
            })
            .await
            .unwrap();

        for (step, op) in ops.into_iter().enumerate() {
            match op {
                MultiSessionRpcOp::NewSession => {
                    world
                        .client
                        .command(&ClientMessage::NewSession)
                        .await
                        .unwrap();
                    let new_sid = tokio::time::timeout(Duration::from_secs(5), async {
                        loop {
                            match app.recv().await {
                                Some(ServerMessage::Authenticated {
                                    session_id,
                                    history_replay_expected: true,
                                    ..
                                }) if !known_set.contains(&session_id) => break session_id,
                                Some(other) => {
                                    record_event(
                                        other,
                                        &mut chunks_by_session,
                                        &mut not_found_count,
                                    );
                                }
                                None => {
                                    panic!("event stream closed before NewSession authenticated")
                                }
                            }
                        }
                    })
                    .await
                    .expect("NewSession must authenticate promptly under concurrent load");
                    known_set.insert(new_sid.clone());
                    sessions.push(new_sid);
                }
                MultiSessionRpcOp::Attach(idx) => {
                    let target = sessions[idx % sessions.len()].clone();
                    world
                        .client
                        .command(&ClientMessage::AttachSession {
                            session_id: Some(target),
                        })
                        .await
                        .unwrap();
                }
                MultiSessionRpcOp::Prompt { idx, delayed } => {
                    let target = sessions[idx % sessions.len()].clone();
                    let content = if delayed {
                        format!("delay:{}", 25 + step)
                    } else {
                        format!("rpc-tag-{step}")
                    };
                    world
                        .client
                        .command(&ClientMessage::Prompt {
                            content: content.clone(),
                            session_id: Some(target.clone()),
                            attachments: None,
                            mode: PromptMode::FollowUp,
                        })
                        .await
                        .unwrap();
                    prompt_owner.insert(content.clone(), target.clone());
                    expected_prompts_by_session
                        .entry(target)
                        .or_default()
                        .push(content);
                }
                MultiSessionRpcOp::Interrupt(idx) => {
                    let target = sessions[idx % sessions.len()].clone();
                    interrupted_sessions.insert(target.clone());
                    world.client.interrupt_app_session(target).await.unwrap();
                }
                MultiSessionRpcOp::UnknownSessionPrompt => {
                    let content = format!("ghost-prompt-{step}");
                    expected_not_found += 1;
                    world
                        .client
                        .command(&ClientMessage::Prompt {
                            content: content.clone(),
                            session_id: Some(format!("missing-session-{step}")),
                            attachments: None,
                            mode: PromptMode::Steer,
                        })
                        .await
                        .unwrap();
                    prompt_owner.insert(content, "__missing__".to_string());
                }
            }
        }

        let all_satisfied = |chunks: &std::collections::HashMap<String, String>,
                             not_found: usize| {
            if not_found < expected_not_found {
                return false;
            }
            for (sid, prompts) in &expected_prompts_by_session {
                if interrupted_sessions.contains(sid) {
                    continue;
                }
                let got = chunks.get(sid).map(String::as_str).unwrap_or("");
                if !prompts.iter().all(|p| got.contains(&format!("answer:{p}"))) {
                    return false;
                }
            }
            true
        };

        tokio::time::timeout(Duration::from_secs(15), async {
            while !all_satisfied(&chunks_by_session, not_found_count) {
                match app.recv().await {
                    Some(msg) => {
                        record_event(msg, &mut chunks_by_session, &mut not_found_count);
                    }
                    None => {
                        panic!("event stream ended before all non-interrupted prompts finished")
                    }
                }
            }
        })
        .await
        .expect("all non-interrupted multi-session prompts must complete");

        while let Ok(Some(msg)) = tokio::time::timeout(Duration::from_millis(20), app.recv()).await
        {
            record_event(msg, &mut chunks_by_session, &mut not_found_count);
        }

        for (prompt, owner) in &prompt_owner {
            let needle = format!("answer:{prompt}");
            for (sid, text) in &chunks_by_session {
                if sid != owner {
                    assert!(
                        !text.contains(&needle),
                        "prompt {prompt:?} owned by {owner} leaked into session {sid}: {text:?}"
                    );
                }
            }
        }
        assert!(
            not_found_count >= expected_not_found,
            "expected at least {expected_not_found} SessionNotFound errors, got {not_found_count}"
        );

        world.close().await;
    })
    .await;
}

#[tokio::test]
async fn kanban_task_board_round_trips_create_list_update_and_transitions() {
    bounded(async {
        let world = World::open().await;
        let session = world.session().await;

        let created = world
            .client
            .call::<CreateTask>(&CreateTaskParams {
                session_id: session.0.clone(),
                title: "reply to landlord".to_string(),
                description: Some("confirm repairs".to_string()),
                source_message: Some("<msg-1@example.com>".to_string()),
                initial_column: None,
            })
            .await
            .unwrap();
        assert_eq!(created.task.column, TaskColumn::Backlog);
        assert_eq!(created.task.session_id, session.0);
        assert_eq!(
            created.task.source_message.as_deref(),
            Some("<msg-1@example.com>")
        );

        let listed = world
            .client
            .call::<ListTasks>(&ListTasksParams {
                session_id: Some(session.0.clone()),
                column: None,
                limit: None,
            })
            .await
            .unwrap();
        assert_eq!(listed.tasks.len(), 1);
        assert_eq!(listed.tasks[0].task_id, created.task.task_id);

        let error = world
            .client
            .call::<TransitionTask>(&TransitionTaskParams {
                task_id: created.task.task_id.clone(),
                to_column: TaskColumn::Done,
            })
            .await
            .unwrap_err();
        assert!(matches!(
            error,
            client_rpc::Error::Remote(RpcError { code: CONFLICT, .. })
        ));

        for column in [
            TaskColumn::Categorised,
            TaskColumn::Queued,
            TaskColumn::InProgress,
            TaskColumn::Review,
        ] {
            let moved = world
                .client
                .call::<TransitionTask>(&TransitionTaskParams {
                    task_id: created.task.task_id.clone(),
                    to_column: column,
                })
                .await
                .unwrap();
            assert_eq!(moved.task.column, column);
        }

        let updated = world
            .client
            .call::<UpdateTask>(&UpdateTaskParams {
                task_id: created.task.task_id.clone(),
                title: Some("renamed".to_string()),
                priority: Some(3),
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(updated.task.title, "renamed");
        assert_eq!(updated.task.priority, 3);
        assert_eq!(updated.task.column, TaskColumn::Review);

        world.close().await;
    })
    .await;
}

proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(12))]

    #[test]
    fn stateful_multi_session_rpc_never_diverts_prompts_or_cross_cancels(
        ops in proptest::collection::vec(multi_session_rpc_op_strategy(), 6..12)
    ) {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        runtime.block_on(run_multi_session_rpc_sequence(ops));
    }
}
