use crate::server::db::{
    message::MessageRepository, provider::ProvidersRepository, session::SessionRepository,
};
use ri_engine::{Engine, EngineEvent, PromptExecutionRequest};
use ri_sdk::{
    config::ModelConfig,
    protocol::{ErrorCode, PromptMode, ServerMessage},
    registry::ToolRegistry,
    session::ChatMessageWrapper,
};
use ri_session::SessionManager;
use std::{
    collections::{HashMap, VecDeque},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};
use tokio::sync::{mpsc, RwLock};
use tokio_util::sync::CancellationToken;

use super::{db, helpers::resolve_session_provider, provider_label_for_api_url};

pub(crate) struct PromptRequest {
    pub completion: Option<tokio::sync::oneshot::Sender<()>>,
    pub content: String,
    pub history: Vec<ChatMessageWrapper>,
    pub compacted_summary: Option<String>,
    pub tx: mpsc::UnboundedSender<ServerMessage>,
    pub cancel_token: CancellationToken,
    pub attachments: Option<Vec<ri_engine::Attachment>>,
    pub supports_vision: bool,
    pub mode: PromptMode,
    pub instructions: Option<String>,
}

#[derive(Clone)]
pub(crate) struct EngineServices {
    pub(crate) tool_registry: Arc<ToolRegistry>,
    pub(crate) http_client: reqwest::Client,
    pub(crate) model_config: ModelConfig,
    pub(crate) db: Arc<db::Database>,
    pub(crate) usage: crate::usage_tracking::UsageStore,
    pub(crate) subscriber_map:
        Arc<RwLock<HashMap<String, Vec<mpsc::UnboundedSender<ServerMessage>>>>>,
    pub(crate) session_engines: Arc<RwLock<HashMap<String, SessionEngineHandle>>>,
    pub(crate) cage_coordinator: Arc<crate::cage::CageCoordinator>,
}

#[derive(Clone)]
pub(crate) struct SessionEngineHandle {
    pub(crate) prompt_tx: mpsc::UnboundedSender<PromptRequest>,
    pub(crate) cancel_token: CancellationToken,
    pub(crate) running: Arc<AtomicBool>,
}

enum PromptState {
    Idle,
    Processing {
        steer_tx: mpsc::UnboundedSender<String>,
    },
}

pub(crate) struct SessionEngine {
    engine: Engine,
    session: Arc<SessionManager>,
    db: Arc<db::Database>,
    usage: crate::usage_tracking::UsageStore,
    subscriber_map: Arc<RwLock<HashMap<String, Vec<mpsc::UnboundedSender<ServerMessage>>>>>,
    prompt_rx: mpsc::UnboundedReceiver<PromptRequest>,
    state: PromptState,
    follow_up_queue: VecDeque<PromptRequest>,
    routed_follow_ups: Arc<tokio::sync::Mutex<VecDeque<PromptRequest>>>,
    stered_follow_ups: Arc<tokio::sync::Mutex<Vec<String>>>,
    qued_wake: Arc<tokio::sync::Notify>,
    active_steer: Arc<tokio::sync::Mutex<Option<mpsc::UnboundedSender<String>>>>,
    active_model: String,
    active_profile: String,
    running: Arc<AtomicBool>,
    session_engines: Arc<RwLock<HashMap<String, SessionEngineHandle>>>,
    cage_coordinator: Arc<crate::cage::CageCoordinator>,
}

const BASE_SYSTEM_PROMPT: &str = concat!(
    include_str!("../../../../prompts/system/00-intro.md"),
    "\n",
    include_str!("../../../../prompts/system/10-file-tools.md"),
    "\n",
    include_str!("../../../../prompts/system/20-bash.md"),
    "\n",
    include_str!("../../../../prompts/system/40-delegation.md"),
    "\n",
    include_str!("../../../../prompts/system/50-workspaces.md"),
    "\n",
    include_str!("../../../../prompts/system/60-git-and-review.md"),
    "\n",
    include_str!("../../../../prompts/system/70-plan-and-execute.md"),
    "\n",
    include_str!("../../../../prompts/system/80-code.md"),
    "\n",
    include_str!("../../../../prompts/system/90-writing.md"),
);

const CUSTOM_ACCESS_TEMPLATE: &str = include_str!("../../../../prompts/session-scope-custom.md");
const FULL_HOST_TEMPLATE: &str = include_str!("../../../../prompts/session-scope-full-host.md");
const CREDENTIAL_GUARD_ON: &str = include_str!("../../../../prompts/credential-guard-on.md");
const CREDENTIAL_GUARD_OFF: &str = include_str!("../../../../prompts/credential-guard-off.md");

pub(crate) fn merged_system_prompt_with_context(workspace_context: String) -> String {
    let mut parts: Vec<String> = Vec::new();
    if !workspace_context.trim().is_empty() {
        parts.push(format!(
            "--- workspace context.md ---\n{}\n--- end context.md ---",
            workspace_context
        ));
    }
    parts.push(BASE_SYSTEM_PROMPT.to_string());
    parts.join("\n\n")
}

fn session_access_prompt_note(
    policy: &ri_sdk::protocol::SessionAccessPolicy,
    working_dir: &std::path::Path,
) -> Option<String> {
    use ri_sdk::protocol::SessionAccessMode;
    match policy.mode {
        SessionAccessMode::Workspace => None,
        SessionAccessMode::Custom => {
            let mut lines: Vec<String> = Vec::new();
            for rule in &policy.extra_fs_rules {
                let mut perms = String::new();
                if rule.read {
                    perms.push('r');
                }
                if rule.write {
                    perms.push('w');
                }
                if rule.exec {
                    perms.push('x');
                }
                lines.push(format!("- `{}` ({perms})", rule.path));
            }
            if policy.allow_localhost {
                lines.push("- Localhost / loopback network connections (`127.0.0.1` / `localhost`) are permitted.".to_string());
            }
            Some(
                CUSTOM_ACCESS_TEMPLATE
                    .replace("{permissions}", &lines.join("\n"))
                    .trim_end()
                    .to_string(),
            )
        }
        SessionAccessMode::FullHost => {
            let guard_note = if policy.credential_guard {
                CREDENTIAL_GUARD_ON.trim_end()
            } else {
                CREDENTIAL_GUARD_OFF.trim_end()
            };
            Some(
                FULL_HOST_TEMPLATE
                    .replace("{working_dir}", &working_dir.display().to_string())
                    .replace("{credential_guard}", guard_note)
                    .trim_end()
                    .to_string(),
            )
        }
    }
}

const AGENTS_MD_START: &str = "--- workspace agents.md ---";
const AGENTS_MD_END: &str = "--- end agents.md ---";

fn format_agents_md_block(agents_md: &str) -> Option<String> {
    if agents_md.trim().is_empty() {
        return None;
    }
    Some(format!("{AGENTS_MD_START}\n{agents_md}\n{AGENTS_MD_END}"))
}

fn prepend_agents_md_block(block: &str, text: &str) -> String {
    if text.starts_with(AGENTS_MD_START) {
        text.to_string()
    } else {
        format!("{block}\n\n{text}")
    }
}

fn prepend_agents_md_to_message(msg: &mut ChatMessageWrapper, block: &str) {
    match msg.content.as_mut() {
        Some(content) => *content = prepend_agents_md_block(block, content),
        None => msg.content = Some(block.to_string()),
    }
    if let Some(blocks) = msg.content_blocks.as_mut() {
        let mut found_text = false;
        for b in blocks.iter_mut() {
            if let ri_sdk::content::ContentBlock::Text { text } = b {
                *text = prepend_agents_md_block(block, text);
                found_text = true;
                break;
            }
        }
        if !found_text {
            blocks.insert(0, ri_sdk::content::ContentBlock::text(block));
        }
    }
}

fn apply_agents_md_to_first_prompt(
    agents_md: &str,
    history: &mut [ChatMessageWrapper],
    prompt: &mut String,
) {
    let Some(block) = format_agents_md_block(agents_md) else {
        return;
    };
    if let Some(first_user) = history
        .iter_mut()
        .find(|m| m.role == ri_sdk::message::MessageRole::User)
    {
        prepend_agents_md_to_message(first_user, &block);
    } else {
        *prompt = prepend_agents_md_block(&block, prompt);
    }
}

const MAX_STERED_MARKERS: usize = 32;

const MAX_FOLLOW_UP_QUEUE: usize = 32;

const TITLE_TIMEOUT: Duration = Duration::from_secs(30);

fn discard_waiting(content: &str, queue: &mut VecDeque<PromptRequest>) -> bool {
    let Some(position) = queue.iter().position(|pending| pending.content == content) else {
        return false;
    };
    queue.remove(position);
    true
}

async fn claim_stered_marker(stered: &tokio::sync::Mutex<Vec<String>>, content: &str) -> bool {
    let mut stered = stered.lock().await;
    claim_stered(content, &mut stered)
}

fn claim_stered(content: &str, stered: &mut Vec<String>) -> bool {
    let Some(position) = stered.iter().position(|marker| marker == content) else {
        return false;
    };
    stered.remove(position);
    true
}

fn spawn_router(
    mut prompt_rx: mpsc::UnboundedReceiver<PromptRequest>,
    actor_tx: mpsc::UnboundedSender<PromptRequest>,
    routed: Arc<tokio::sync::Mutex<VecDeque<PromptRequest>>>,
    stered: Arc<tokio::sync::Mutex<Vec<String>>>,
    active_steer: Arc<tokio::sync::Mutex<Option<mpsc::UnboundedSender<String>>>>,
    wake: Arc<tokio::sync::Notify>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        while let Some(request) = prompt_rx.recv().await {
            if matches!(request.mode, PromptMode::Steer) {
                let delivered = {
                    let active = active_steer.lock().await;
                    match active.as_ref() {
                        Some(steer) => {
                            {
                                let mut queue = routed.lock().await;
                                if !discard_waiting(&request.content, &mut queue) {
                                    let mut stered = stered.lock().await;
                                    if !stered.iter().any(|marker| marker == &request.content) {
                                        stered.push(request.content.clone());
                                        if stered.len() > MAX_STERED_MARKERS {
                                            stered.remove(0);
                                        }
                                    }
                                }
                            }
                            steer.send(request.content.clone()).is_ok()
                        }
                        None => false,
                    }
                };
                if delivered {
                    continue;
                }
            }
            if matches!(request.mode, PromptMode::FollowUp) {
                let mut queue = routed.lock().await;
                if queue.len() < MAX_FOLLOW_UP_QUEUE {
                    queue.push_back(request);
                    drop(queue);
                    wake.notify_one();
                    continue;
                }
                let _ = request.tx.send(ServerMessage::error(
                    ErrorCode::InternalError,
                    "Follow-up queue is full; try again after processing completes.".to_string(),
                ));
                continue;
            }
            if actor_tx.send(request).is_err() {
                break;
            }
        }
    })
}

impl SessionEngine {
    async fn load_agents_md(&self) -> String {
        self.db
            .load_session_workspace_agents_md(self.session.get_session_id())
            .await
    }

    async fn spawn_session_title(
        &self,
        initial_prompt: &str,
        model_config: ModelConfig,
        cancel: CancellationToken,
    ) {
        let session_id = self.session.get_session_id().to_string();
        if matches!(
            self.db.session_title(&session_id).await,
            Ok(Some(title)) if !title.trim().is_empty()
        ) {
            return;
        }
        tokio::spawn(
            SessionTitle {
                db: self.db.clone(),
                subscribers: self.subscriber_map.clone(),
                engines: self.session_engines.clone(),
                client: self.engine.http_client().clone(),
                model_config,
                session_id,
                initial_prompt: initial_prompt.to_string(),
                cancel,
            }
            .run(),
        );
    }

    pub(crate) fn spawn(
        services: EngineServices,
        session: Arc<SessionManager>,
        active_model: String,
        active_profile: String,
    ) -> SessionEngineHandle {
        let EngineServices {
            tool_registry,
            http_client,
            model_config,
            db,
            usage,
            subscriber_map,
            session_engines,
            cage_coordinator,
        } = services;
        let (prompt_tx, prompt_rx): (
            mpsc::UnboundedSender<PromptRequest>,
            mpsc::UnboundedReceiver<PromptRequest>,
        ) = mpsc::unbounded_channel();
        let (actor_tx, actor_rx) = mpsc::unbounded_channel();
        let routed_follow_ups = Arc::new(tokio::sync::Mutex::new(VecDeque::new()));
        let stered_follow_ups: Arc<tokio::sync::Mutex<Vec<String>>> =
            Arc::new(tokio::sync::Mutex::new(Vec::new()));
        let active_steer: Arc<tokio::sync::Mutex<Option<mpsc::UnboundedSender<String>>>> =
            Arc::new(tokio::sync::Mutex::new(None));
        let qued_wake = Arc::new(tokio::sync::Notify::new());
        spawn_router(
            prompt_rx,
            actor_tx,
            routed_follow_ups.clone(),
            stered_follow_ups.clone(),
            active_steer.clone(),
            qued_wake.clone(),
        );
        let cancel_token = CancellationToken::new();
        let ct = cancel_token.clone();
        let running = Arc::new(AtomicBool::new(false));
        let running_for_task = running.clone();
        let engines_for_task = session_engines.clone();

        tokio::spawn(async move {
            let engine = Engine::with_client(tool_registry, model_config, http_client);
            SessionEngine {
                engine,
                session,
                db,
                usage,
                subscriber_map,
                prompt_rx: actor_rx,
                state: PromptState::Idle,
                follow_up_queue: VecDeque::new(),
                routed_follow_ups,
                stered_follow_ups,
                qued_wake,
                active_steer,
                active_model,
                active_profile,
                running: running_for_task,
                session_engines: engines_for_task,
                cage_coordinator,
            }
            .run(ct)
            .await;
        });

        SessionEngineHandle {
            prompt_tx,
            cancel_token,
            running,
        }
    }

    async fn run(mut self, engine_cancel: CancellationToken) {
        self.flush_alerts().await;
        loop {
            {
                let mut routed = self.routed_follow_ups.lock().await;
                let mut stered = self.stered_follow_ups.lock().await;
                while let Some(request) = routed.pop_front() {
                    if claim_stered(&request.content, &mut stered) {
                        continue;
                    }
                    self.follow_up_queue.push_back(request);
                }
                if self.follow_up_queue.is_empty() {
                    stered.clear();
                }
            }
            if matches!(self.state, PromptState::Idle) && !self.follow_up_queue.is_empty() {
                while let Some(request) = self.follow_up_queue.pop_front() {
                    if claim_stered_marker(&self.stered_follow_ups, &request.content).await {
                        continue;
                    }
                    if engine_cancel.is_cancelled() {
                        let _ = request.tx.send(ServerMessage::error(
                            ErrorCode::InternalError,
                            "Queued follow-up cancelled with the session.".to_string(),
                        ));
                        continue;
                    }
                    self.run_ster_turns(request, &engine_cancel).await;
                }
                Self::broadcast_history(
                    &self.db,
                    &self.subscriber_map,
                    self.session.get_session_id(),
                    &self.active_model,
                    &self.active_profile,
                )
                .await;
                self.broadcast(ServerMessage::processing_status(
                    self.session.get_session_id(),
                    false,
                    0,
                ))
                .await;
                self.flush_alerts().await;
            }

            tokio::select! {
                _ = engine_cancel.cancelled() => break,
                _ = self.qued_wake.notified() => {}
                maybe_request = self.prompt_rx.recv() => {
                    let Some(request) = maybe_request else { break };

                    let is_idle = matches!(self.state, PromptState::Idle);

                    if is_idle {
                        self.run_ster_turns(request, &engine_cancel).await;

                        if self.follow_up_queue.is_empty()
                            && self.routed_follow_ups.lock().await.is_empty()
                        {
                            Self::broadcast_history(
                                &self.db, &self.subscriber_map,
                                self.session.get_session_id(),
                                &self.active_model, &self.active_profile,
                            ).await;
                            self.broadcast(ServerMessage::processing_status(self.session.get_session_id(), false, 0)).await;
                            self.flush_alerts().await;
                        }
                    } else {
                        let steer_tx = match &self.state {
                            PromptState::Processing { steer_tx } => steer_tx.clone(),
                            _ => unreachable!(),
                        };

                        match request.mode {
                            PromptMode::Steer => {
                                if steer_tx.send(request.content).is_err() {
                                    let _ = request.tx.send(ServerMessage::error(
                                        ErrorCode::InternalError,
                                        "Steer channel closed.".to_string(),
                                    ));
                                }
                            }
                            PromptMode::FollowUp => {
                                if self.follow_up_queue.len() >= MAX_FOLLOW_UP_QUEUE {
                                    let _ = request.tx.send(ServerMessage::error(
                                        ErrorCode::InternalError,
                                        "Follow-up queue is full; try again after processing completes."
                                            .to_string(),
                                    ));
                                } else {
                                    self.follow_up_queue.push_back(request);
                                }
                                self.broadcast(ServerMessage::processing_status(
                            self.session.get_session_id(),
                            true,
                            self.follow_up_queue.len(),
                        )).await;
                            }
                        }
                    }
                }
            }
        }
    }

    async fn flush_alerts(&mut self) {
        let session_id = self.session.get_session_id().to_string();
        let queued = super::alerts::take_pending(&self.db, &session_id).await;
        for (id, content) in queued {
            let context = self.session.build_model_context().await;
            self.follow_up_queue.push_back(PromptRequest {
                completion: None,
                content,
                history: context.messages,
                compacted_summary: context.summary.map(|summary| summary.text),
                tx: super::alerts::fanout(&self.subscriber_map, &session_id),
                cancel_token: CancellationToken::new(),
                attachments: None,
                supports_vision: false,
                mode: PromptMode::FollowUp,
                instructions: None,
            });
            super::alerts::delivered(&self.db, id).await;
            self.qued_wake.notify_one();
        }
    }

    async fn process_one_prompt(
        &mut self,
        mut request: PromptRequest,
        steer_rx: Option<&mut mpsc::UnboundedReceiver<String>>,
    ) {
        let completion = request.completion.take();
        if completion.is_some() {
            let context = self.session.build_model_context().await;
            request.history = context.messages;
            request.compacted_summary = context.summary.map(|summary| summary.text);
        }
        self.process_one_prompt_inner(request, steer_rx).await;
        if let Some(completion) = completion {
            let _ = completion.send(());
        }
    }

    async fn run_ster_turns(&mut self, request: PromptRequest, engine_cancel: &CancellationToken) {
        let (ster_tx, mut ster_rx) = mpsc::unbounded_channel();
        *self.active_steer.lock().await = Some(ster_tx.clone());
        self.state = PromptState::Processing { steer_tx: ster_tx };
        self.running.store(true, Ordering::Relaxed);
        self.broadcast(ServerMessage::processing_status(
            self.session.get_session_id(),
            true,
            self.follow_up_queue.len(),
        ))
        .await;

        self.process_one_prompt(request, Some(&mut ster_rx)).await;

        let mut waiting: VecDeque<String> = VecDeque::new();
        {
            let mut active = self.active_steer.lock().await;
            *active = None;
            while let Ok(content) = ster_rx.try_recv() {
                waiting.push_back(content);
            }
        }
        while let Some(content) = waiting.pop_front() {
            if engine_cancel.is_cancelled() {
                break;
            }
            let next = self.ster_request(content).await;
            self.process_one_prompt(next, Some(&mut ster_rx)).await;
        }

        self.state = PromptState::Idle;
        self.running.store(false, Ordering::Relaxed);
    }

    async fn ster_request(&self, content: String) -> PromptRequest {
        let session_id = self.session.get_session_id().to_string();
        let context = self.session.build_model_context().await;
        PromptRequest {
            completion: None,
            content,
            history: context.messages,
            compacted_summary: context.summary.map(|summary| summary.text),
            tx: super::alerts::fanout(&self.subscriber_map, &session_id),
            cancel_token: CancellationToken::new(),
            attachments: None,
            supports_vision: false,
            mode: PromptMode::Steer,
            instructions: None,
        }
    }

    async fn process_one_prompt_inner(
        &mut self,
        request: PromptRequest,
        steer_rx: Option<&mut mpsc::UnboundedReceiver<String>>,
    ) {
        let _execution_guard = self
            .db
            .session_worktree_lock(self.session.get_session_id())
            .await
            .lock_owned()
            .await;
        let access_policy = self
            .cage_coordinator
            .effective_session_access(self.session.get_session_id())
            .await;
        let working_dir =
            match crate::server::dispatch::session::direct_tool_working_dir_for_access(
                self.db.as_ref(),
                Some(&self.session),
                &access_policy,
            )
            .await
            {
                Ok(dir) => dir,
                Err(error) => {
                    let _ = request.tx.send(ServerMessage::error(
                        ErrorCode::InvalidRequest,
                        error.to_string(),
                    ));
                    return;
                }
            };
        let user_content = request.content.clone();
        let content_blocks =
            request
                .attachments
                .as_ref()
                .filter(|a| !a.is_empty())
                .map(|attachments| {
                    let mut blocks =
                        vec![ri_sdk::content::ContentBlock::text(user_content.clone())];
                    for a in attachments.iter().filter(|a| a.mime.starts_with("image/")) {
                        let url = match &a.data_url {
                            Some(url) => url.to_string(),
                            None => format!(
                                "uploads/{}",
                                a.path
                                    .file_name()
                                    .map(|f| f.to_string_lossy().to_string())
                                    .unwrap_or_else(|| a.name.clone())
                            ),
                        };
                        blocks.push(ri_sdk::content::ContentBlock::image_url_named(
                            url,
                            Some("high".to_string()),
                            a.name.clone(),
                        ));
                    }
                    blocks
                });
        let mut user_msg = ChatMessageWrapper::user(user_content.clone());
        user_msg.content_blocks = content_blocks;
        let entry_id = match self.session.append_message(user_msg).await {
            Ok(id) => id,
            Err(error) => {
                let _ = request.tx.send(ServerMessage::error(
                    ErrorCode::InternalError,
                    format!("Failed to persist session entry: {error}"),
                ));
                return;
            }
        };
        let _ = request.tx.send(ServerMessage::EntryPersisted {
            session_id: self.session.get_session_id().to_string(),
            role: ri_sdk::message::MessageRole::User,
            entry_id,
            content: user_content.clone(),
        });

        let mut api_url_override: Option<String> = None;
        let mut api_key_override: Option<String> = None;
        let mut model_override: Option<String> = None;
        let mut provider_override: Option<String> = None;
        let mut max_tokens_override: Option<u32> = None;
        let mut context_window_override: Option<usize> = None;

        if let Some(model_info) = self.session.get_model().await {
            self.active_model = model_info.model_id.clone();
            let provider = match resolve_session_provider(
                self.db.as_ref(),
                &model_info.provider,
                &model_info.model_id,
            )
            .await
            {
                Ok(Some(provider)) => Some(provider),
                Ok(None)
                    if model_info.provider
                        == provider_label_for_api_url(&self.engine.model_config().api_url) =>
                {
                    None
                }
                Ok(None) => {
                    let _ = request.tx.send(ServerMessage::error(
                        ErrorCode::ProviderError,
                        format!("Provider '{}' is not configured.", model_info.provider),
                    ));
                    return;
                }
                Err(error) => {
                    let _ = request.tx.send(ServerMessage::error(
                        ErrorCode::ProviderError,
                        error.to_string(),
                    ));
                    return;
                }
            };

            if let Some(provider) = provider {
                api_url_override = Some(provider.api_url.clone());
                let (cred_res, cached_res) = tokio::join!(
                    self.db
                        .resolve_provider_credential(&provider.name, self.engine.http_client()),
                    self.db.get_cached_models(&provider.name),
                );
                api_key_override = match cred_res {
                    Ok(key) => key,
                    Err(error) => {
                        let _ = request.tx.send(ServerMessage::error(
                            ErrorCode::ProviderError,
                            error.to_string(),
                        ));
                        return;
                    }
                };
                provider_override = Some(provider.name.clone());
                if let Ok(cached) = cached_res {
                    if let Some(model) = cached.iter().find(|model| model.id == model_info.model_id)
                    {
                        max_tokens_override = model.max_output_tokens;
                        context_window_override = model.context_window.map(|value| value as usize);
                    }
                }
            } else {
                api_url_override = Some(self.engine.model_config().api_url.clone());
                api_key_override = self.engine.model_config().api_key.clone();
                provider_override = Some(model_info.provider.clone());
            }
            model_override = Some(model_info.model_id.clone());
        }

        let mut title_model = self.engine.model_config().clone();
        if let Some(model) = &model_override {
            title_model.model = model.clone();
        }
        if let Some(api_url) = &api_url_override {
            title_model.api_url = api_url.clone();
        }
        if let Some(api_key) = &api_key_override {
            title_model.api_key = Some(api_key.clone());
        }
        self.spawn_session_title(&user_content, title_model, request.cancel_token.clone())
            .await;

        let thinking_level = self.session.get_thinking_level().await;
        let _ = request.tx.send(ServerMessage::authenticated_with_thinking(
            self.session.get_session_id().to_string(),
            &self.active_model,
            &thinking_level,
            None,
            false,
        ));

        let (workspace_context, agents_md) = tokio::join!(
            self.db
                .load_session_workspace_context(self.session.get_session_id()),
            self.load_agents_md(),
        );
        let mut persona_prompt = merged_system_prompt_with_context(workspace_context);
        if let Some(scope_note) = session_access_prompt_note(&access_policy, &working_dir) {
            persona_prompt = format!("{persona_prompt}\n\n{scope_note}");
        }
        if let Some(instructions) = request.instructions.as_deref() {
            persona_prompt = format!("{instructions}\n\n{persona_prompt}");
        }
        let mut prompt = request.content;
        let mut history = request.history;
        let compacted_summary = request.compacted_summary;
        apply_agents_md_to_first_prompt(&agents_md, &mut history, &mut prompt);

        let (event_tx, mut event_rx) = mpsc::unbounded_channel::<EngineEvent>();

        let event_session = self.session.clone();
        let event_tx_frontend = request.tx.clone();
        let usage = self.usage.clone();
        let event_db = self.db.clone();
        let overflow_reported = Arc::new(AtomicBool::new(false));
        let overflow_reported_event = overflow_reported.clone();
        let event_handle = tokio::spawn(async move {
            while let Some(event) = event_rx.recv().await {
                if matches!(event, EngineEvent::ContextOverflow { .. }) {
                    overflow_reported_event.store(true, Ordering::Relaxed);
                }
                SessionEngine::dispatch_event(
                    event,
                    &event_tx_frontend,
                    &event_session,
                    &usage,
                    &event_db,
                )
                .await;
            }
            if let Err(e) = event_session.sync_all_to_db().await {
                log::error!("failed to persist session after prompt: {e}");
            }
        });

        let sid_for_turn = self.session.get_session_id().to_string();
        if let Some(tracker) = self.cage_coordinator.undo_tracker() {
            tracker.begin_turn(&sid_for_turn, &working_dir, &user_content);
        }

        let result = self
            .engine
            .process_prompt(PromptExecutionRequest {
                prompt,
                history,
                compacted_summary,
                summarizer_override: None,
                event_tx,
                cancel_token: request.cancel_token,
                context_override: context_window_override.map(|cw| {
                    let mut ctx = self.engine.model_config().context.clone();
                    ctx.context_window = cw;
                    ctx
                }),
                api_key: api_key_override.clone(),
                model_override,
                provider_override,
                persona_prompt: Some(persona_prompt),
                api_url_override,
                api_key_override,
                max_tokens_override,

                attachments: request.attachments,
                supports_vision: request.supports_vision,
                session_id: Some(self.session.get_session_id().to_string()),
                thinking_level: ri_sdk::config::ThinkingLevel::parse(&thinking_level),
                working_dir,
                steer_rx,
            })
            .await;

        let _ = event_handle.await;

        if let Err(e) = result {
            let err_msg = format!("{}", e);
            if !err_msg.contains("cancelled") {
                log::error!("Error processing prompt: {}", err_msg);
                if !overflow_reported.load(Ordering::Relaxed) {
                    let _ = request
                        .tx
                        .send(ServerMessage::error(ErrorCode::InternalError, err_msg));
                }
            }
        }

        self.running.store(false, Ordering::Relaxed);

        let sid = self.session.get_session_id().to_string();
        if let Some(tracker) = self.cage_coordinator.undo_tracker() {
            tracker.end_turn(&sid);
            if let Ok(turns) = tracker.list_history(&sid).await {
                self.broadcast(ServerMessage::UndoHistory {
                    session_id: sid.clone(),
                    turns,
                })
                .await;
            }
        }
        if let Some(reverted) = self.cage_coordinator.on_turn_finished(&sid).await {
            if let Err(e) = self.db.set_session_access_policy(&sid, &reverted).await {
                log::warn!("failed to persist reverted access policy for {sid}: {e}");
            }
            let effective_cwd =
                crate::server::dispatch::session::direct_tool_working_dir_for_access(
                    self.db.as_ref(),
                    Some(&self.session),
                    &reverted,
                )
                .await
                .ok()
                .map(|p| p.display().to_string())
                .unwrap_or_default();
            self.broadcast(ServerMessage::SessionAccessUpdated {
                session_id: sid.clone(),
                policy: reverted,
                effective_cwd,
            })
            .await;
        }

        let db_clone = self.db.clone();
        let subs = self.subscriber_map.clone();
        let engines = self.session_engines.clone();
        tokio::spawn(async move {
            crate::server::dispatch::session::broadcast_sessions_list(&db_clone, &subs, &engines)
                .await;
        });
    }

    async fn broadcast(&self, msg: ServerMessage) {
        let mut sub = self.subscriber_map.write().await;
        if let Some(senders) = sub.get_mut(self.session.get_session_id()) {
            senders.retain(|tx| tx.send(msg.clone()).is_ok());
            if senders.is_empty() {
                sub.remove(self.session.get_session_id());
            }
        }
    }

    async fn dispatch_event(
        event: EngineEvent,
        tx: &mpsc::UnboundedSender<ServerMessage>,
        session: &SessionManager,
        usage_store: &crate::usage_tracking::UsageStore,
        db: &db::Database,
    ) {
        match event {
            EngineEvent::StreamReset => {
                let _ = tx.send(ServerMessage::StreamReset {
                    session_id: session.get_session_id().to_string(),
                });
            }
            EngineEvent::Chunk { content } => {
                let _ = tx.send(ServerMessage::chunk(session.get_session_id(), content));
            }
            EngineEvent::ReasoningChunk { content } => {
                let _ = tx.send(ServerMessage::chunk_with_reasoning(
                    session.get_session_id(),
                    "",
                    content,
                ));
            }
            EngineEvent::ChunkWithReasoning { content, reasoning } => {
                let _ = tx.send(ServerMessage::chunk_with_reasoning(
                    session.get_session_id(),
                    content,
                    reasoning,
                ));
            }
            EngineEvent::ToolCall {
                call_id,
                name,
                arguments,
            } => {
                let _ = tx.send(ServerMessage::tool_call(
                    session.get_session_id(),
                    call_id,
                    name,
                    arguments,
                ));
            }
            EngineEvent::ToolTextDelta {
                call_id,
                tool_name,
                delta,
            } => {
                let _ = tx.send(ServerMessage::tool_text_delta(
                    session.get_session_id(),
                    call_id,
                    tool_name,
                    delta,
                ));
            }
            EngineEvent::ToolProgress {
                call_id,
                output_chunk,
            } => {
                let _ = tx.send(ServerMessage::tool_progress(
                    session.get_session_id(),
                    call_id,
                    output_chunk,
                ));
            }
            EngineEvent::ToolResult {
                call_id,
                output,
                success,
                presentation,
            } => {
                match session
                    .append_message(ChatMessageWrapper::tool_with_presentation(
                        &call_id,
                        &output,
                        presentation.clone(),
                        success,
                    ))
                    .await
                {
                    Ok(id) => id,
                    Err(error) => {
                        let _ = tx.send(ServerMessage::error(
                            ErrorCode::InternalError,
                            format!("Failed to persist session entry: {error}"),
                        ));
                        return;
                    }
                };
                let _ = tx.send(ServerMessage::tool_result(
                    session.get_session_id(),
                    call_id,
                    output,
                    success,
                    presentation,
                ));
            }
            EngineEvent::AssistantMessage {
                content,
                reasoning,
                tool_calls,
            } => {
                let saved_content = content.clone().unwrap_or_default();
                let entry_id = match session
                    .append_message(ChatMessageWrapper {
                        role: ri_sdk::message::MessageRole::Assistant,
                        content,
                        tool_calls,
                        tool_call_id: None,
                        reasoning,
                        tool_presentation: None,
                        tool_success: None,
                        content_blocks: None,
                    })
                    .await
                {
                    Ok(id) => id,
                    Err(error) => {
                        let _ = tx.send(ServerMessage::error(
                            ErrorCode::InternalError,
                            format!("Failed to persist session entry: {error}"),
                        ));
                        return;
                    }
                };
                let _ = tx.send(ServerMessage::EntryPersisted {
                    session_id: session.get_session_id().to_string(),
                    role: ri_sdk::message::MessageRole::Assistant,
                    entry_id,
                    content: saved_content,
                });
            }
            EngineEvent::MessageComplete { usage } => {
                let _ = tx.send(ServerMessage::complete(
                    session.get_session_id(),
                    uuid::Uuid::new_v4().to_string(),
                    usage,
                ));
            }
            EngineEvent::InteractionComplete {
                usage,
                model,
                provider,
                session_id,
            } => {
                usage_store
                    .record_interaction(
                        session_id.as_deref().unwrap_or(session.get_session_id()),
                        &model,
                        provider.as_deref(),
                        &usage,
                    )
                    .await;
                let _ = tx.send(ServerMessage::interaction_complete_attributed(
                    usage, model, provider, session_id,
                ));
            }
            EngineEvent::ConnectionRetry { status } => {
                let _ = tx.send(ServerMessage::ConnectionRetry {
                    session_id: session.get_session_id().to_string(),
                    status,
                });
            }
            EngineEvent::InteractionInterrupted => {
                let _ = tx.send(ServerMessage::interaction_interrupted());
            }
            EngineEvent::TaskSnapshot { snapshot } => {
                let _ = tx.send(ServerMessage::task_snapshot(snapshot));
            }
            EngineEvent::TaskEvent { event } => {
                let _ = tx.send(ServerMessage::task_event(event));
            }
            EngineEvent::PanelNavigate {
                request_id,
                url,
                title,
            } => {
                let _ = tx.send(ServerMessage::PanelNavigate {
                    session_id: Some(session.get_session_id().to_string()),
                    request_id,
                    url,
                    title,
                });
            }
            EngineEvent::PanelCancel { request_id } => {
                let _ = tx.send(ServerMessage::PanelCancel {
                    request_id,
                    session_id: session.get_session_id().to_string(),
                });
            }
            EngineEvent::PanelCommand {
                request_id,
                action,
                selector,
                value,
                js,
            } => {
                let _ = tx.send(ServerMessage::PanelToolCommand {
                    request_id,
                    session_id: Some(session.get_session_id().to_string()),
                    action,
                    selector,
                    value,
                    js,
                });
            }
            EngineEvent::ContextCompacted {
                summary,
                folded_messages,
                kept_messages,
                tokens_before,
                tokens_after,
                reason,
            } => {
                let record = CompactionRecord {
                    summary,
                    folded_messages,
                    kept_messages,
                    tokens_before,
                    tokens_after,
                    reason,
                };
                record.persist(session, tx).await;
            }
            EngineEvent::ContextOverflow {
                estimated_tokens,
                context_window,
                heaviest,
            } => {
                let _ = tx.send(ServerMessage::error(
                    ErrorCode::InvalidRequest,
                    context_overflow_message(estimated_tokens, context_window, &heaviest),
                ));
            }
            EngineEvent::ContextWindowLearned {
                model,
                provider,
                window,
            } => match provider.filter(|name| !name.trim().is_empty()) {
                Some(provider) => {
                    match db
                        .record_model_context_window(&provider, &model, window)
                        .await
                    {
                        Ok(()) => log::info!(
                            "stored the {window}-token window {provider}/{model} enforces"
                        ),
                        Err(error) => log::warn!(
                            "could not store the learned {window}-token window for \
                             {provider}/{model}: {error}"
                        ),
                    }
                }
                None => log::info!(
                    "learned a {window}-token window for {model} with no provider to store it on"
                ),
            },
            EngineEvent::UserMessage { content } => {
                let entry_id = match session
                    .append_message(ChatMessageWrapper::user(content.clone()))
                    .await
                {
                    Ok(id) => id,
                    Err(error) => {
                        let _ = tx.send(ServerMessage::error(
                            ErrorCode::InternalError,
                            format!("Failed to persist session entry: {error}"),
                        ));
                        return;
                    }
                };
                let _ = tx.send(ServerMessage::EntryPersisted {
                    session_id: session.get_session_id().to_string(),
                    role: ri_sdk::message::MessageRole::User,
                    entry_id,
                    content,
                });
            }
        }
    }

    async fn broadcast_history(
        db: &db::Database,
        subscriber_map: &RwLock<HashMap<String, Vec<mpsc::UnboundedSender<ServerMessage>>>>,
        session_id: &str,
        active_model: &str,
        active_profile: &str,
    ) {
        let _ = (active_model, active_profile);
        let has_subscribers = {
            let sub = subscriber_map.read().await;
            sub.get(session_id)
                .is_some_and(|senders| !senders.is_empty())
        };
        if !has_subscribers {
            return;
        }
        let Ok(msgs) = db.build_session_context(session_id).await else {
            return;
        };
        let mut entries = Vec::with_capacity(msgs.len());
        for (idx, msg) in msgs.iter().enumerate() {
            entries.push(ri_sdk::protocol::HistoryEntry {
                role: msg.role,
                content: msg.content.clone(),
                tool_calls: None,
                tool_call_id: msg.tool_call_id.clone(),
                reasoning: msg.reasoning.clone(),
                tool_presentation: None,
                tool_success: None,
                entry_index: Some(idx),
                entry_id: msg.entry_id.clone(),
                created_at: msg.created_at.clone(),
                content_blocks: msg.content_blocks.clone(),
            });
        }
        let batch = ServerMessage::HistoryBatch {
            session_id: Some(session_id.to_string()),
            entries,
        };
        let mut sub = subscriber_map.write().await;
        if let Some(senders) = sub.get_mut(session_id) {
            senders.retain(|sender| sender.send(batch.clone()).is_ok());
            if senders.is_empty() {
                sub.remove(session_id);
            }
        }
    }
}

pub(crate) struct CompactionRecord {
    pub(crate) summary: String,
    pub(crate) folded_messages: usize,
    pub(crate) kept_messages: usize,
    pub(crate) tokens_before: u32,
    pub(crate) tokens_after: u32,
    pub(crate) reason: String,
}

impl CompactionRecord {
    pub(crate) async fn persist(
        self,
        session: &SessionManager,
        tx: &mpsc::UnboundedSender<ServerMessage>,
    ) {
        let CompactionRecord {
            summary,
            folded_messages,
            kept_messages,
            tokens_before,
            tokens_after,
            reason,
        } = self;
        let branch = session.get_branch().await;
        let message_entries: Vec<String> = branch
            .iter()
            .filter(|entry| matches!(entry, ri_sdk::session::SessionEntry::Message(_)))
            .map(|entry| entry.id().to_string())
            .collect();
        let Some(boundary) = compaction_boundary(&message_entries, kept_messages) else {
            log::warn!("compaction folded nothing the session persisted; skipping the entry");
            return;
        };
        match session
            .append_compaction(summary, boundary, tokens_before)
            .await
        {
            Ok(entry_id) => {
                log::info!(
                    "compacted {} message(s) ({reason}) into entry {entry_id}; \
                 {tokens_before} tokens before, {tokens_after} after",
                    folded_messages
                );
                let _ = tx.send(ServerMessage::ContextCompacted {
                    session_id: session.get_session_id().to_string(),
                    folded_messages,
                    kept_messages,
                    tokens_before,
                    tokens_after,
                    reason,
                });
            }
            Err(error) => log::warn!("failed to persist compaction: {error}"),
        }
    }
}

fn compaction_boundary(message_entries: &[String], kept: usize) -> Option<String> {
    let index = message_entries.len().checked_sub(kept + 1)?;
    message_entries.get(index).cloned()
}

pub(crate) fn context_overflow_message(
    estimated_tokens: usize,
    context_window: usize,
    heaviest: &str,
) -> String {
    let detail = if heaviest.trim().is_empty() {
        String::new()
    } else {
        format!(" (heaviest messages: {heaviest})")
    };
    format!(
        "This request needs about {estimated_tokens} tokens but the model window is \
         {context_window}. Every finished step was folded, oversized tool output was \
         elided and the summary was held under its ceiling, so what is left is content \
         ri cannot shorten without changing the task{detail}. Switch to a larger-context \
         model, or split the request into smaller turns."
    )
}

struct SessionTitle {
    db: Arc<db::Database>,
    subscribers: Arc<RwLock<HashMap<String, Vec<mpsc::UnboundedSender<ServerMessage>>>>>,
    engines: Arc<RwLock<HashMap<String, SessionEngineHandle>>>,
    client: reqwest::Client,
    model_config: ModelConfig,
    session_id: String,
    initial_prompt: String,
    cancel: CancellationToken,
}

impl SessionTitle {
    async fn run(self) {
        let generated = tokio::time::timeout(
            TITLE_TIMEOUT,
            ri_engine::title::generate(
                &self.client,
                &self.model_config,
                &self.initial_prompt,
                &self.cancel,
            ),
        )
        .await;
        let title = match generated {
            Ok(Ok(Some(title))) => Some(title),
            Ok(Ok(None)) => fallback_session_title(&self.initial_prompt),
            Ok(Err(error)) => {
                log::warn!("Title generation failed for {}: {error}", self.session_id);
                fallback_session_title(&self.initial_prompt)
            }
            Err(_) => {
                log::warn!("Title generation timed out for {}", self.session_id);
                fallback_session_title(&self.initial_prompt)
            }
        };
        let Some(title) = title else {
            return;
        };
        match self
            .db
            .set_session_title_if_empty(&self.session_id, &title)
            .await
        {
            Ok(true) => {
                crate::server::dispatch::session::broadcast_sessions_list(
                    &self.db,
                    &self.subscribers,
                    &self.engines,
                )
                .await;
            }
            Ok(false) => {}
            Err(e) => log::warn!("Failed to set title for {}: {e}", self.session_id),
        }
    }
}

fn fallback_session_title(first_message: &str) -> Option<String> {
    let title = first_message
        .split_whitespace()
        .take(7)
        .collect::<Vec<_>>()
        .join(" ");
    let title = title
        .chars()
        .filter(|ch| !ch.is_control())
        .take(ri_engine::title::MAX_TITLE_CHARS)
        .collect::<String>();
    (!title.is_empty()).then_some(title)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(content: &str) -> PromptRequest {
        let (tx, _rx) = mpsc::unbounded_channel();
        PromptRequest {
            completion: None,
            content: content.to_string(),
            history: Vec::new(),
            compacted_summary: None,
            tx,
            cancel_token: CancellationToken::new(),
            attachments: None,
            supports_vision: false,
            mode: PromptMode::FollowUp,
            instructions: None,
        }
    }

    #[tokio::test]
    async fn an_interaction_records_its_tokens_with_the_calling_engine() {
        let dir = tempfile::tempdir().unwrap();
        let db = Arc::new(
            db::Database::open(&dir.path().join("usage.db"))
                .await
                .unwrap(),
        );
        db.ensure_session("s-usage").await;
        let usage = crate::usage_tracking::UsageStore::open(db.pool().clone(), None).await;
        let session = Arc::new(SessionManager::create(
            Arc::new(db.pool().clone()),
            dir.path(),
            Some("s-usage"),
            None,
        ));
        let (tx, mut rx) = mpsc::unbounded_channel();

        SessionEngine::dispatch_event(
            EngineEvent::InteractionComplete {
                usage: ri_sdk::protocol::TokenUsage {
                    prompt_tokens: 120,
                    completion_tokens: 30,
                    total_tokens: 150,
                    cache_hit_tokens: 7,
                    cache_miss_tokens: 113,
                },
                model: "model-from-event".to_string(),
                provider: Some("provider-from-event".to_string()),
                session_id: Some("s-usage".to_string()),
            },
            &tx,
            &session,
            &usage,
            &db,
        )
        .await;

        assert!(
            matches!(
                rx.try_recv().expect("the client still gets the message"),
                ServerMessage::InteractionComplete { .. }
            ),
            "recording must not swallow the message"
        );
        let records = usage.records();
        assert_eq!(records.len(), 1, "one interaction, one row");
        let record = &records[0];
        assert_eq!(record.model, "model-from-event");
        assert_eq!(record.provider, "provider-from-event");
        assert_eq!(record.session_id, "s-usage");
        assert_eq!(record.prompt_tokens, 120);
        assert_eq!(record.completion_tokens, 30);
        assert_eq!(record.cache_hit_tokens, 7);
        assert_eq!(record.cache_miss_tokens, 113);
    }

    #[tokio::test]
    async fn an_engine_takes_over_an_alert_queued_while_it_was_away() {
        let dir = tempfile::tempdir().unwrap();
        let db = Arc::new(
            db::Database::open(&dir.path().join("alerts.db"))
                .await
                .unwrap(),
        );
        db.ensure_session("s-alert").await;
        db.upsert_session("s-alert", "Parent").await.unwrap();
        let usage = crate::usage_tracking::UsageStore::open(db.pool().clone(), None).await;
        let id = crate::server::alerts::enqueue(&db, "s-alert", "r-1", "run r-1 finished")
            .await
            .unwrap();

        let subscribers: Arc<RwLock<HashMap<String, Vec<mpsc::UnboundedSender<ServerMessage>>>>> =
            Arc::new(RwLock::new(HashMap::new()));
        let (seen_tx, mut seen_rx) = mpsc::unbounded_channel();
        subscribers
            .write()
            .await
            .entry("s-alert".to_string())
            .or_default()
            .push(seen_tx);
        let session = Arc::new(SessionManager::create(
            Arc::new(db.pool().clone()),
            dir.path(),
            Some("s-alert"),
            None,
        ));
        let engine = SessionEngine::spawn(
            EngineServices {
                tool_registry: Arc::new(ToolRegistry::new()),
                http_client: reqwest::Client::builder().no_proxy().build().unwrap(),
                model_config: ModelConfig::default(),
                db: db.clone(),
                usage,
                subscriber_map: subscribers,
                session_engines: Arc::new(RwLock::new(HashMap::new())),
                cage_coordinator: Arc::new(crate::cage::CageCoordinator::new(Default::default())),
            },
            session,
            "model".to_string(),
            "provider".to_string(),
        );

        let started = tokio::time::timeout(std::time::Duration::from_secs(10), async {
            loop {
                if let Some(message) = seen_rx.recv().await {
                    if matches!(message, ServerMessage::Authenticated { .. }) {
                        return;
                    }
                }
            }
        })
        .await;
        assert!(started.is_ok(), "the queued alert never became a turn");
        let left: i64 = sqlx::query_scalar("SELECT count(*) FROM pending_alerts WHERE id = ?")
            .bind(id)
            .fetch_one(db.pool())
            .await
            .unwrap();
        assert_eq!(left, 0, "a delivered alert is cleared");
        engine.cancel_token.cancel();
    }

    #[test]
    fn the_overflow_message_states_the_numbers_and_the_way_out() {
        let message = context_overflow_message(120_000, 64_000, "#1 user 118000 tokens");
        assert!(message.contains("120000"), "{message}");
        assert!(message.contains("64000"), "{message}");
        assert!(
            message.contains("heaviest messages: #1 user 118000 tokens"),
            "{message}"
        );
        assert!(message.contains("larger-context model"), "{message}");
        assert!(
            !message.contains("Start a new session"),
            "branching or starting over replays the same entry: {message}"
        );
        assert!(!message.contains("  "), "wrap artefacts leaked: {message}");
    }

    #[test]
    fn the_compaction_boundary_anchors_on_the_last_folded_message() {
        let entries: Vec<String> = (0..5).map(|i| format!("e{i}")).collect();

        assert_eq!(compaction_boundary(&entries, 0).as_deref(), Some("e4"));
        assert_eq!(compaction_boundary(&entries, 1).as_deref(), Some("e3"));
        assert_eq!(compaction_boundary(&entries, 4).as_deref(), Some("e0"));
        assert_eq!(compaction_boundary(&entries, 5), None);
        assert_eq!(compaction_boundary(&[], 0), None);
        assert_eq!(compaction_boundary(&entries, 99), None);
    }

    fn contents(queue: &VecDeque<PromptRequest>) -> Vec<String> {
        queue
            .iter()
            .map(|request| request.content.clone())
            .collect()
    }

    #[test]
    fn promoting_a_qued_prompt_drops_one_matching_copy() {
        let mut queue = VecDeque::from([request("first"), request("second")]);
        assert!(discard_waiting("second", &mut queue));
        assert_eq!(contents(&queue), vec!["first".to_string()]);
        assert!(!discard_waiting("second", &mut queue));
        assert_eq!(contents(&queue), vec!["first".to_string()]);
        assert!(discard_waiting("first", &mut queue));
        assert!(queue.is_empty());
    }

    #[tokio::test]
    async fn a_ster_reaches_the_turn_that_is_running() {
        let (prompt_tx, prompt_rx) = mpsc::unbounded_channel();
        let (actor_tx, mut actor_rx) = mpsc::unbounded_channel();
        let routed = Arc::new(tokio::sync::Mutex::new(VecDeque::new()));
        let active_steer = Arc::new(tokio::sync::Mutex::new(None));
        let _router = spawn_router(
            prompt_rx,
            actor_tx,
            routed.clone(),
            Arc::new(tokio::sync::Mutex::new(Vec::new())),
            active_steer.clone(),
            Arc::new(tokio::sync::Notify::new()),
        );
        let (ster_tx, mut ster_rx) = mpsc::unbounded_channel();
        *active_steer.lock().await = Some(ster_tx);

        prompt_tx
            .send(stered_request("take the other route"))
            .expect("router alive");

        let delivered = tokio::time::timeout(std::time::Duration::from_secs(5), ster_rx.recv())
            .await
            .expect("a ster must reach the running turn")
            .expect("ster channel open");
        assert_eq!(delivered, "take the other route");
        assert!(
            actor_rx.try_recv().is_err(),
            "a delivered ster never becomes a second turn"
        );
        assert!(contents(&*routed.lock().await).is_empty());
    }

    #[tokio::test]
    async fn a_ster_after_the_door_closes_leaves_the_channel_empty() {
        let (prompt_tx, prompt_rx) = mpsc::unbounded_channel();
        let (actor_tx, mut actor_rx) = mpsc::unbounded_channel();
        let (ster_tx, mut ster_rx) = mpsc::unbounded_channel();
        let active_steer = Arc::new(tokio::sync::Mutex::new(Some(ster_tx)));
        let _router = spawn_router(
            prompt_rx,
            actor_tx,
            Arc::new(tokio::sync::Mutex::new(VecDeque::new())),
            Arc::new(tokio::sync::Mutex::new(Vec::new())),
            active_steer.clone(),
            Arc::new(tokio::sync::Notify::new()),
        );

        *active_steer.lock().await = None;
        prompt_tx
            .send(stered_request("after the door"))
            .expect("router alive");

        let forwarded = tokio::time::timeout(std::time::Duration::from_secs(5), actor_rx.recv())
            .await
            .expect("a closed door must not swallow the ster")
            .expect("actor channel open");
        assert_eq!(forwarded.content, "after the door");
        assert!(
            ster_rx.try_recv().is_err(),
            "the turn that finished drains nothing"
        );
    }

    #[tokio::test]
    async fn a_routed_follow_up_wakes_the_engine() {
        let (prompt_tx, prompt_rx) = mpsc::unbounded_channel();
        let (actor_tx, mut actor_rx) = mpsc::unbounded_channel();
        let routed = Arc::new(tokio::sync::Mutex::new(VecDeque::new()));
        let wake = Arc::new(tokio::sync::Notify::new());
        let _router = spawn_router(
            prompt_rx,
            actor_tx,
            routed.clone(),
            Arc::new(tokio::sync::Mutex::new(Vec::new())),
            Arc::new(tokio::sync::Mutex::new(None)),
            wake.clone(),
        );

        prompt_tx.send(request("follow up")).expect("router alive");

        tokio::time::timeout(std::time::Duration::from_secs(5), wake.notified())
            .await
            .expect("a routed follow-up must wake the engine");
        assert_eq!(
            contents(&*routed.lock().await),
            vec!["follow up".to_string()]
        );
        assert!(
            actor_rx.try_recv().is_err(),
            "follow-ups wait in the routed queue, not the actor channel"
        );
    }

    #[tokio::test]
    async fn the_routed_queue_rejects_follow_ups_past_the_shared_bound() {
        let (prompt_tx, prompt_rx) = mpsc::unbounded_channel();
        let (actor_tx, _actor_rx) = mpsc::unbounded_channel();
        let routed = Arc::new(tokio::sync::Mutex::new(VecDeque::new()));
        let wake = Arc::new(tokio::sync::Notify::new());
        let _router = spawn_router(
            prompt_rx,
            actor_tx,
            routed.clone(),
            Arc::new(tokio::sync::Mutex::new(Vec::new())),
            Arc::new(tokio::sync::Mutex::new(None)),
            wake.clone(),
        );

        let mut replies = Vec::new();
        for index in 0..=MAX_FOLLOW_UP_QUEUE {
            let mut pending = request(&format!("follow up {index}"));
            let (tx, rx) = mpsc::unbounded_channel();
            pending.tx = tx;
            replies.push(rx);
            prompt_tx.send(pending).expect("router alive");
        }

        let rejection = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                for reply in replies.iter_mut() {
                    if let Ok(message) = reply.try_recv() {
                        return message;
                    }
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("the router must answer a rejected follow-up");

        assert!(
            matches!(
                rejection,
                ServerMessage::Error { ref message, .. } if message.contains("Follow-up queue is full")
            ),
            "got {rejection:?}"
        );
        let queued = contents(&*routed.lock().await);
        assert_eq!(queued.len(), MAX_FOLLOW_UP_QUEUE);
        assert_eq!(queued.last().map(String::as_str), Some("follow up 31"));
    }

    fn stered_request(content: &str) -> PromptRequest {
        PromptRequest {
            completion: None,
            mode: PromptMode::Steer,
            ..request(content)
        }
    }

    #[tokio::test]
    async fn a_steer_with_nothing_running_reaches_the_engine() {
        let (prompt_tx, prompt_rx) = mpsc::unbounded_channel();
        let (actor_tx, mut actor_rx) = mpsc::unbounded_channel();
        let routed = Arc::new(tokio::sync::Mutex::new(VecDeque::new()));
        let _router = spawn_router(
            prompt_rx,
            actor_tx,
            routed.clone(),
            Arc::new(tokio::sync::Mutex::new(Vec::new())),
            Arc::new(tokio::sync::Mutex::new(None)),
            Arc::new(tokio::sync::Notify::new()),
        );

        prompt_tx
            .send(stered_request("just go"))
            .expect("router alive");

        let forwarded = tokio::time::timeout(std::time::Duration::from_secs(5), actor_rx.recv())
            .await
            .expect("engine must see the prompt")
            .expect("actor channel open");
        assert_eq!(forwarded.content, "just go");
        assert!(contents(&*routed.lock().await).is_empty());
    }

    #[test]
    fn a_stered_marker_is_claimed_once() {
        let mut stered = vec!["same text".to_string()];
        assert!(claim_stered("same text", &mut stered));
        assert!(stered.is_empty());
        assert!(!claim_stered("same text", &mut stered));
        assert!(!claim_stered("other text", &mut stered));
    }

    #[test]
    fn a_promoted_prompt_never_runs_twice() {
        for drained in [false, true] {
            for slot in 0..2 {
                let queued = ["promoted", "other"];
                let mut routed: VecDeque<PromptRequest> = VecDeque::new();
                let mut waiting: VecDeque<PromptRequest> = VecDeque::new();
                let mut stered: Vec<String> = Vec::new();
                for content in queued {
                    if drained {
                        waiting.push_back(request(content));
                    } else {
                        routed.push_back(request(content));
                    }
                }

                let promoted = queued[slot];
                if !discard_waiting(promoted, &mut routed) {
                    stered.push(promoted.to_string());
                }

                while let Some(next) = routed.pop_front() {
                    if claim_stered(&next.content, &mut stered) {
                        continue;
                    }
                    waiting.push_back(next);
                }
                let mut ran: Vec<String> = Vec::new();
                while let Some(next) = waiting.pop_front() {
                    if claim_stered(&next.content, &mut stered) {
                        continue;
                    }
                    ran.push(next.content);
                }

                let expected: Vec<String> = queued
                    .iter()
                    .enumerate()
                    .filter(|(index, _)| *index != slot)
                    .map(|(_, content)| content.to_string())
                    .collect();
                assert_eq!(
                    ran, expected,
                    "drained={drained} slot={slot}: only the untouched copy runs"
                );
            }
        }
    }

    #[test]
    fn a_failed_title_generation_falls_back_to_the_first_words_of_the_prompt() {
        assert_eq!(
            fallback_session_title("  Fix the parser crash when paths contain emoji please  ")
                .as_deref(),
            Some("Fix the parser crash when paths contain")
        );
        assert!(fallback_session_title(" \n\t ").is_none());
        assert_eq!(
            fallback_session_title(&"x".repeat(200))
                .expect("title")
                .chars()
                .count(),
            ri_engine::title::MAX_TITLE_CHARS
        );
    }

    #[tokio::test]
    async fn a_provider_that_cannot_answer_still_leaves_one_fallback_title() {
        let dir = tempfile::tempdir().unwrap();
        let db = Arc::new(
            db::Database::open(&dir.path().join("title.db"))
                .await
                .unwrap(),
        );
        db.ensure_session("s-title").await;
        db.upsert_session("s-title", "").await.unwrap();
        let subscribers: Arc<RwLock<HashMap<String, Vec<mpsc::UnboundedSender<ServerMessage>>>>> =
            Arc::new(RwLock::new(HashMap::new()));
        let (tx, mut rx) = mpsc::unbounded_channel();
        subscribers
            .write()
            .await
            .entry("s-title".to_string())
            .or_default()
            .push(tx);
        let engines = Arc::new(RwLock::new(HashMap::new()));
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let unreachable = || ModelConfig {
            api_url: "not a url".to_string(),
            ..ModelConfig::default()
        };

        SessionTitle {
            db: db.clone(),
            subscribers: subscribers.clone(),
            engines: engines.clone(),
            client: client.clone(),
            model_config: unreachable(),
            session_id: "s-title".to_string(),
            initial_prompt: "Fix the parser crash when paths contain emoji".to_string(),
            cancel: CancellationToken::new(),
        }
        .run()
        .await;

        assert_eq!(
            db.session_title("s-title").await.unwrap().as_deref(),
            Some("Fix the parser crash when paths contain")
        );
        assert!(
            matches!(
                rx.try_recv()
                    .expect("the title must reach the session list"),
                ServerMessage::SessionsList { .. }
            ),
            "the session list is republished once the title lands"
        );

        SessionTitle {
            db: db.clone(),
            subscribers,
            engines,
            client,
            model_config: unreachable(),
            session_id: "s-title".to_string(),
            initial_prompt: "A later prompt that must not rename the session".to_string(),
            cancel: CancellationToken::new(),
        }
        .run()
        .await;

        assert_eq!(
            db.session_title("s-title").await.unwrap().as_deref(),
            Some("Fix the parser crash when paths contain")
        );
        assert!(
            rx.try_recv().is_err(),
            "a titled session must not republish the list"
        );
    }

    #[test]
    fn merged_system_prompt_uses_base_when_context_empty() {
        assert_eq!(
            merged_system_prompt_with_context(String::new()),
            BASE_SYSTEM_PROMPT
        );
        assert_eq!(
            merged_system_prompt_with_context("   ".to_string()),
            BASE_SYSTEM_PROMPT
        );
    }

    #[test]
    fn merged_system_prompt_does_not_include_agents_md() {
        let merged = merged_system_prompt_with_context(String::new());
        assert!(!merged.contains("--- workspace agents.md ---"), "{merged}");
        assert_eq!(merged, BASE_SYSTEM_PROMPT);
    }

    #[test]
    fn merged_system_prompt_with_context_injects_before_base() {
        let merged = merged_system_prompt_with_context(
            "Project: gpui desktop.\nDecision: keep panels.".to_string(),
        );
        assert!(merged.contains("Project: gpui desktop."), "{merged}");
        let ctx_pos = merged.find("--- workspace context.md ---").unwrap();
        let base_pos = merged.find(BASE_SYSTEM_PROMPT).unwrap();
        assert!(ctx_pos < base_pos, "context must precede base prompt");
        assert!(
            merged.trim_end().ends_with(BASE_SYSTEM_PROMPT.trim_end()),
            "base prompt must come last"
        );
        let no_ctx = merged_system_prompt_with_context(String::new());
        assert!(!no_ctx.contains("--- workspace context.md ---"));
        let bare = merged_system_prompt_with_context(String::new());
        assert_eq!(bare, BASE_SYSTEM_PROMPT);
        assert!(!bare.to_lowercase().contains("persona"));
    }

    #[test]
    fn first_prompt_gets_agents_md_when_history_has_no_user() {
        let mut history = vec![ChatMessageWrapper::assistant("hi")];
        let mut prompt = "Do the thing.".to_string();
        apply_agents_md_to_first_prompt("Be terse.", &mut history, &mut prompt);
        assert!(prompt.starts_with(AGENTS_MD_START), "{prompt}");
        assert!(prompt.contains("Be terse."), "{prompt}");
        assert!(prompt.contains("Do the thing."), "{prompt}");
        assert_eq!(history[0].content.as_deref(), Some("hi"));
    }

    #[test]
    fn later_turn_attaches_agents_md_to_first_user_message() {
        let mut history = vec![
            ChatMessageWrapper::user("Do the thing."),
            ChatMessageWrapper::assistant("Done."),
        ];
        let mut prompt = "And this.".to_string();
        apply_agents_md_to_first_prompt("Be terse.", &mut history, &mut prompt);
        let first = history[0].content.as_deref().unwrap();
        assert!(first.starts_with(AGENTS_MD_START), "{first}");
        assert!(first.contains("Be terse."), "{first}");
        assert!(first.contains("Do the thing."), "{first}");
        assert_eq!(prompt, "And this.");
    }

    #[test]
    fn empty_agents_md_is_a_noop() {
        let mut history = vec![ChatMessageWrapper::user("Do the thing.")];
        let mut prompt = "Next.".to_string();
        apply_agents_md_to_first_prompt("   ", &mut history, &mut prompt);
        assert_eq!(history[0].content.as_deref(), Some("Do the thing."));
        assert_eq!(prompt, "Next.");
    }

    #[test]
    fn later_turn_prefixes_first_user_content_blocks() {
        let mut msg = ChatMessageWrapper::user("Do the thing.");
        msg.content_blocks = Some(vec![
            ri_sdk::content::ContentBlock::text("Do the thing."),
            ri_sdk::content::ContentBlock::image_url("uploads/a.png", Some("high".into())),
        ]);
        let mut history = vec![msg];
        let mut prompt = "Next.".to_string();
        apply_agents_md_to_first_prompt("Be terse.", &mut history, &mut prompt);
        let blocks = history[0].content_blocks.as_ref().unwrap();
        match &blocks[0] {
            ri_sdk::content::ContentBlock::Text { text } => {
                assert!(text.starts_with(AGENTS_MD_START), "{text}");
                assert!(text.contains("Do the thing."), "{text}");
            }
            other => panic!("expected text block, got {other:?}"),
        }
        assert!(matches!(
            blocks[1],
            ri_sdk::content::ContentBlock::ImageUrl { .. }
        ));
        assert_eq!(prompt, "Next.");
    }

    #[test]
    fn agents_md_is_not_double_wrapped() {
        let block = format_agents_md_block("Be terse.").unwrap();
        let mut history = vec![ChatMessageWrapper::user(prepend_agents_md_block(
            &block,
            "Do the thing.",
        ))];
        let mut prompt = "Next.".to_string();
        apply_agents_md_to_first_prompt("Be terse.", &mut history, &mut prompt);
        let first = history[0].content.as_deref().unwrap();
        assert_eq!(first.matches(AGENTS_MD_START).count(), 1, "{first}");
        assert_eq!(prompt, "Next.");
    }

    #[test]
    fn system_prompt_fragments_are_all_concatenated_in_filename_order() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../prompts/system");
        let mut files: Vec<_> = std::fs::read_dir(&dir)
            .unwrap_or_else(|e| panic!("read {}: {e}", dir.display()))
            .map(|entry| entry.expect("readable entry").path())
            .filter(|path| path.extension().is_some_and(|ext| ext == "md"))
            .collect();
        files.sort();
        assert!(!files.is_empty(), "no fragments under {}", dir.display());

        let mut previous = 0;
        let last = files.len() - 1;
        for (index, path) in files.into_iter().enumerate() {
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            let text =
                std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {name}: {e}"));
            let body = text.trim_end();
            assert!(!body.is_empty(), "{name} is empty");
            assert!(
                text.ends_with('\n') && !text.ends_with("\n\n"),
                "{name} must end with exactly one newline"
            );
            if index == last {
                assert!(
                    BASE_SYSTEM_PROMPT.ends_with(&format!("{body}\n")),
                    "{name} must be the last fragment in the concat"
                );
            } else {
                assert!(
                    BASE_SYSTEM_PROMPT.contains(&format!("{body}\n\n")),
                    "{name} is glued to the fragment after it: the join needs its newline"
                );
            }
            let at = BASE_SYSTEM_PROMPT
                .find(body)
                .unwrap_or_else(|| panic!("{name} is not in the BASE_SYSTEM_PROMPT concat"));
            assert!(
                at >= previous,
                "{name} is concatenated out of filename order"
            );
            previous = at;
        }
    }
}
