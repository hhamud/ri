use super::super::{db::provider::ProvidersRepository, Server};
use super::{encode, internal, params, timeout};
use ri_sdk::protocol::rpc::*;
use tokio_util::sync::CancellationToken;

pub(super) async fn dispatch(
    server: &Server,
    request: &Request,
    cancel: &CancellationToken,
) -> Result<Box<serde_json::value::RawValue>, RpcError> {
    let raw = request.params.as_deref();
    match request.method.as_str() {
        Complete::NAME => encode(&complete(server, params::<Complete>(raw)?, cancel).await?),
        CreateSession::NAME => {
            let _permit = server
                .rpc
                .slots
                .clone()
                .try_acquire_owned()
                .map_err(|_| RpcError::new(BUSY, "Server execution limit reached"))?;
            encode(&create_session(server, params::<CreateSession>(raw)?).await?)
        }
        StartRun::NAME => encode(&super::runs::start(server, params::<StartRun>(raw)?).await?),
        GetRun::NAME => encode(&super::runs::get(server, &params::<GetRun>(raw)?.run_id).await?),
        CancelRun::NAME => {
            encode(&super::runs::cancel(server, &params::<CancelRun>(raw)?.run_id).await?)
        }
        CreateTask::NAME => encode(&create_task(server, params::<CreateTask>(raw)?).await?),
        ListTasks::NAME => encode(&list_tasks(server, params::<ListTasks>(raw)?).await?),
        UpdateTask::NAME => encode(&update_task(server, params::<UpdateTask>(raw)?).await?),
        TransitionTask::NAME => {
            encode(&transition_task(server, params::<TransitionTask>(raw)?).await?)
        }
        _ => Err(RpcError::new(-32601, "Method not found")),
    }
}

const TASK_LIST_DEFAULT_LIMIT: u32 = 200;
const TASK_LIST_MAX_LIMIT: u32 = 1000;

fn task_store_error(error: ri_session::TaskStoreError) -> RpcError {
    match error {
        ri_session::TaskStoreError::NotFound(id) => {
            RpcError::new(NOT_FOUND, format!("Task not found: {id}"))
        }
        ri_session::TaskStoreError::InvalidTransition { from, to } => RpcError::new(
            CONFLICT,
            format!("Invalid column transition: {from:?} -> {to:?}"),
        ),
        ri_session::TaskStoreError::Invalid(message) => RpcError::invalid_params(message),
        other => internal(other),
    }
}

async fn create_task(
    server: &Server,
    request: CreateTaskParams,
) -> Result<CreateTaskResult, RpcError> {
    let task = server
        .tasks
        .create(ri_session::NewTask {
            session_id: request.session_id,
            title: request.title,
            description: request.description,
            source_message: request.source_message,
            column: request
                .initial_column
                .unwrap_or(ri_sdk::protocol::rpc::TaskColumn::Backlog),
        })
        .await
        .map_err(task_store_error)?;
    Ok(CreateTaskResult { task })
}

async fn list_tasks(
    server: &Server,
    request: ListTasksParams,
) -> Result<ListTasksResult, RpcError> {
    if request.limit.unwrap_or(TASK_LIST_DEFAULT_LIMIT) > TASK_LIST_MAX_LIMIT {
        return Err(RpcError::invalid_params(format!(
            "limit must be at most {TASK_LIST_MAX_LIMIT}"
        )));
    }
    let tasks = server
        .tasks
        .list(
            request.session_id.as_deref(),
            request.column,
            request.limit.unwrap_or(TASK_LIST_DEFAULT_LIMIT),
        )
        .await
        .map_err(task_store_error)?;
    Ok(ListTasksResult { tasks })
}

async fn update_task(
    server: &Server,
    request: UpdateTaskParams,
) -> Result<UpdateTaskResult, RpcError> {
    let task = server
        .tasks
        .update(
            &request.task_id,
            ri_session::TaskPatch {
                title: request.title,
                description: request.description,
                category: request.category,
                priority: request.priority,
                steps: request.steps,
            },
        )
        .await
        .map_err(task_store_error)?;
    Ok(UpdateTaskResult { task })
}

async fn transition_task(
    server: &Server,
    request: TransitionTaskParams,
) -> Result<TransitionTaskResult, RpcError> {
    let task = server
        .tasks
        .transition(&request.task_id, request.to_column)
        .await
        .map_err(task_store_error)?;
    Ok(TransitionTaskResult { task })
}

pub(super) async fn selected_model(
    server: &Server,
    selection: &ModelSelection,
) -> Result<(String, ri_sdk::ModelConfig), RpcError> {
    let mut config = server.model_config.clone();
    if let Some(model) = &selection.model {
        if model.trim().is_empty() || model.len() > 256 {
            return Err(RpcError::invalid_params("Invalid model identity"));
        }
        config.model = model.clone();
    }
    let provider = if let Some(name) = &selection.provider {
        if name.trim().is_empty() || name.len() > 256 {
            return Err(RpcError::invalid_params("Invalid provider identity"));
        }
        Some(
            server
                .db
                .get_provider(name)
                .await
                .map_err(internal)?
                .ok_or_else(|| RpcError::new(NOT_FOUND, "Provider not configured"))?,
        )
    } else {
        super::super::helpers::resolve_session_provider(
            &server.db,
            &super::super::provider_label_for_api_url(&config.api_url),
            &config.model,
        )
        .await
        .map_err(|error| RpcError::invalid_params(error.to_string()))?
    };
    let name = match provider {
        Some(provider) => {
            if provider.category != ri_sdk::ProviderCategory::Llm {
                return Err(RpcError::invalid_params("Provider is not an LLM provider"));
            }
            config.api_url = provider.api_url;
            config.api_key = server
                .db
                .resolve_provider_credential(&provider.name, &server.http_client)
                .await
                .map_err(|error| RpcError::new(PROVIDER_FAILED, error.to_string()))?;
            provider.name
        }
        None => super::super::provider_label_for_api_url(&config.api_url),
    };
    Ok((name, config))
}

async fn complete(
    server: &Server,
    request: CompleteParams,
    cancel: &CancellationToken,
) -> Result<CompleteResult, RpcError> {
    let deadline = timeout(request.timeout_secs, 120, 600)?;
    if request.user.trim().is_empty() {
        return Err(RpcError::invalid_params("user must not be empty"));
    }
    if request.max_output_tokens == Some(0) {
        return Err(RpcError::invalid_params(
            "max_output_tokens must be positive",
        ));
    }
    let _permit = server
        .rpc
        .slots
        .clone()
        .try_acquire_owned()
        .map_err(|_| RpcError::new(BUSY, "Server execution limit reached"))?;
    let execution = async {
        let (provider, config) = selected_model(server, &request.selection).await?;
        let model = config.model.clone();
        let engine = ri_engine::Engine::with_client(
            std::sync::Arc::new(ri_sdk::ToolRegistry::new()),
            config,
            server.http_client.clone(),
        );
        let thinking = request
            .thinking
            .map(|thinking| match thinking {
                Thinking::None => ri_sdk::ThinkingLevel::None,
                Thinking::Low => ri_sdk::ThinkingLevel::Low,
                Thinking::Medium => ri_sdk::ThinkingLevel::Medium,
                Thinking::High => ri_sdk::ThinkingLevel::High,
            })
            .or(Some(engine.model_config().thinking_level));
        let output = engine
            .complete(
                ri_engine::completion::CompletionRequest {
                    system: request.system,
                    user: request.user,
                    max_output_tokens: request.max_output_tokens,
                    thinking,
                },
                cancel,
            )
            .await
            .map_err(|error| match error {
                ri_engine::completion::CompletionError::Cancelled => {
                    RpcError::new(CANCELLED, "Completion cancelled")
                }
                error => {
                    log::warn!("RPC completion failed for provider {provider}: {error}");
                    RpcError::new(PROVIDER_FAILED, error.to_string())
                }
            })?;
        if let Some(usage) = &output.usage {
            server
                .usage_store
                .record(
                    &model,
                    Some(&provider),
                    "rpc-completion",
                    crate::usage_tracking::TokenCounts {
                        prompt: usage.prompt_tokens,
                        completion: usage.completion_tokens,
                        cache_hit: usage.cache_hit_tokens,
                        cache_miss: usage.cache_miss_tokens,
                    },
                )
                .await;
        }
        Ok(CompleteResult {
            text: output.text,
            usage: output.usage,
            provider,
            model,
            finish_reason: output.finish_reason,
        })
    };
    tokio::select! {
        biased;
        _ = cancel.cancelled() => Err(RpcError::new(CANCELLED, "Completion cancelled")),
        result = tokio::time::timeout(deadline, execution) => result.unwrap_or_else(|_| Err(RpcError::new(DEADLINE_EXCEEDED, "Completion deadline exceeded"))),
    }
}

async fn create_session(
    server: &Server,
    request: CreateSessionParams,
) -> Result<CreateSessionResult, RpcError> {
    let (provider, config) = selected_model(server, &request.selection).await?;
    let cwd = std::env::current_dir().map_err(internal)?;
    let session = super::super::workspace_session::create(
        &server.db,
        &server.runtime,
        &server.cage_coordinator,
        &server.sessions,
        &request.workspace_id,
        &cwd,
    )
    .await
    .map_err(|error| {
        use super::super::workspace_session::CreateError;
        match error {
            CreateError::NotFound => RpcError::new(NOT_FOUND, "Workspace not found"),
            CreateError::Unavailable(message) => RpcError::invalid_params(message),
            CreateError::Worktree(_) => RpcError::invalid_params(error.to_string()),
            CreateError::Load(_) | CreateError::Persist(_) => internal(error),
        }
    })?;
    session
        .append_model_change(provider, config.model)
        .await
        .map_err(internal)?;
    session
        .append_thinking_level_change(config.thinking_level.as_str())
        .await
        .map_err(internal)?;
    super::super::dispatch::session::broadcast_sessions_list(
        &server.db,
        &server.subscriber_map,
        &server.session_engines,
    )
    .await;
    Ok(CreateSessionResult {
        session_id: SessionId(session.get_session_id().to_string()),
    })
}
