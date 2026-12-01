//! Per-session engine task.
//!
//! Each SessionEngine is a long-lived tokio task that owns an Engine and
//! processes prompts sequentially for one session. Multiple WebSocket
//! connections viewing the same session share the engine via a cloned
//! SessionEngineHandle.
//!
//! First-writer-wins gate: only one prompt runs at a time per session.
//! Additional tabs that try to send while the engine is busy receive a
//! WriteConflict error.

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
};
use tokio::sync::{mpsc, RwLock};
use tokio_util::sync::CancellationToken;

use super::{db, helpers::resolve_session_provider, provider_label_for_api_url};

/// A request to process a prompt, sent from a WebSocket connection to the engine.
pub(crate) struct PromptRequest {
    pub completion: Option<tokio::sync::oneshot::Sender<()>>,
    pub content: String,
    pub history: Vec<ChatMessageWrapper>,
    /// Summary replacing steps compacted in earlier turns, if any.
    pub compacted_summary: Option<String>,
    pub tx: mpsc::UnboundedSender<ServerMessage>,
    pub cancel_token: CancellationToken,
    pub attachments: Option<Vec<ri_engine::Attachment>>,
    pub supports_vision: bool,
    pub mode: PromptMode,
    /// Role instructions for this turn, placed before the base prompt. Set by
    /// a delegated child so it knows it is one; `None` for a user's turn.
    pub instructions: Option<String>,
}

/// Server-owned state every engine shares.
///
/// Grouped rather than passed one by one so a new service (usage, alerts) does
/// not change the signature at every spawn site, and so a spawned engine keeps
/// the shared maps instead of a copy.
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

/// Handle to a running SessionEngine. Cloned per WebSocket connection.
#[derive(Clone)]
pub(crate) struct SessionEngineHandle {
    pub(crate) prompt_tx: mpsc::UnboundedSender<PromptRequest>,
    pub(crate) cancel_token: CancellationToken,
    pub(crate) running: Arc<AtomicBool>,
}

/// State of the session's prompt processing.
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
    /// Where a finished interaction's tokens are recorded. Usage belongs to the
    /// engine that spent them, so the socket forwarder no longer records it.
    usage: crate::usage_tracking::UsageStore,
    subscriber_map: Arc<RwLock<HashMap<String, Vec<mpsc::UnboundedSender<ServerMessage>>>>>,
    prompt_rx: mpsc::UnboundedReceiver<PromptRequest>,
    state: PromptState,
    follow_up_queue: VecDeque<PromptRequest>,
    routed_follow_ups: Arc<tokio::sync::Mutex<VecDeque<PromptRequest>>>,
    /// Contents that were promoted out of the queue by a steer. A copy that was
    /// already drained out of `routed_follow_ups` before the steer arrived is
    /// dropped here instead of running a second time. Consumed on match.
    stered_follow_ups: Arc<tokio::sync::Mutex<Vec<String>>>,
    /// Signalled by the router whenever it parks a prompt in
    /// `routed_follow_ups`. While idle the engine only waits on the actor
    /// channel, so without this wake a follow-up routed into the queue would
    /// never be looked at again.
    qued_wake: Arc<tokio::sync::Notify>,
    active_steer: Arc<tokio::sync::Mutex<Option<mpsc::UnboundedSender<String>>>>,
    active_model: String,
    active_profile: String,
    running: Arc<AtomicBool>,
    session_engines: Arc<RwLock<HashMap<String, SessionEngineHandle>>>,
    cage_coordinator: Arc<crate::cage::CageCoordinator>,
}

/// Operating instructions appended to every session's system prompt.
/// Workspace context.md comes first when present; this block documents
/// the native file/search tools, the bash contract, and the file/uv idioms.
const BASE_SYSTEM_PROMPT: &str = "\
You are ri, an agent running on a local or remote server inside a session \
containment cage whose working directory is the session workspace.

## Fast file & search tools (REQUIRED for all file reads, writes, edits, listings, aggregation, and search)
- `read`: Read one or multiple files in a single call with 1-indexed line numbers \
  (supports `offset`/`limit` and batch `files`). Backed by an in-memory cache \
  inside the session cage and safe to call in parallel.
- `edit`: Apply exact single or multi-hunk replacements (`old_string`/`new_string` \
  or `edits`) atomically with a unified diff.
- `write`: Create or overwrite a file atomically with a unified diff.
- `find`: Sub-millisecond in-RAM file finder, directory lister, and codebase aggregator \
  (`query`/`glob`/`regex`, `path` or batch `paths: [...]`, `depth: 1` for shallow \
  `ls -1`-style listings, `mode: \"dirs\"`, `mode: \"stats\"` for per-directory file/line/size \
  totals, and `include_stats: true` for exact per-file line counts).
- `grep`: Sub-millisecond cache-aligned in-RAM trigram + SIMD content search \
  (literal, regex, fuzzy, multi-pattern `patterns`, `definitions_only`, `output_mode: \"count\"`, \
  and context lines).
- ALWAYS use `read`, `edit`, `write`, `find`, and `grep` for inspecting, listing, \
  aggregating, searching, creating, and editing workspace files. NEVER invoke `bash` with `cat`, \
  `head`, `tail`, `nl`, `less`, `sed`, `awk`, `perl -i`, `grep`, `rg`, `ag`, `find`, `fd`, \
  `ls`, `tree`, `wc`, `xargs`, `tee`, `echo >`, `printf >`, heredocs (`<<EOF`), or shell loops \
  over files/directories — the native tools avoid process-spawn overhead, answer directory \
  listings and line-count rollups from RAM in <1ms, keep the search index coherent, run inside \
  the same kernel containment cage, and return full untruncated output. Batch independent \
  `read`/`find`/`grep` calls in parallel.

## bash
- Reserve `bash` strictly for builds, tests, linters, `git`, `gh`, package managers, \
  and running commands or scripts — NOT for reading, listing, counting, searching, \
  writing, or editing files.
- Provision extra CLIs with uv/uvx (`uvx markitdown file.pdf`, \
  `uv tool install ruff`). Do not assume packages are preinstalled.
- Prefer short, targeted commands so stdout stays focused and relevant.

## Tools
- There is no inbox tool and no python tool.

## Delegation
Where `subagents` is available, delegating is the default for parallelisable work, not an
optimisation to weigh up. When a task decomposes into two or more independent subtasks —
separate files, separate modules, separate searches, separate experiments — call
`subagents run` with those subtasks rather than doing them one after another inline.
Breaking a task into pieces and then executing every piece yourself is the failure this
contract exists to prevent.

Call shape:

```json
{\"action\":\"run\",\n \"tasks\":[{\"id\":\"a\",\"prompt\":\"...\"},\n          {\"id\":\"b\",\"prompt\":\"...\",\"depends_on\":[\"a\"]}],\n \"max_parallel\":4,\n \"timeout_secs\":300}
```

`id` is unique within the run; a node without `depends_on` starts at once; `provider` and
`model` are optional per node, require each other, and default to yours — call
`subagents providers` before choosing a pair. Give each node a self-contained prompt with
its own file ownership, acceptance criteria and only the context it needs. Children share
this workspace and permissions: parallelize only disjoint writes or read-only work, and
order overlapping writes with `depends_on`. Keep your own turn for integration — review
child results and validate the integrated whole.

Delegation is asynchronous: `subagents run` returns a run id immediately and the run
reports back to you as a follow-up message when it finishes. Never sleep, poll, or redo
that work in the meantime — end the turn, or do work that does not touch the children's
files. A finished run's full output is written under `.ri/subagents/<run_id>/`.

## Workspaces
- Sessions live in a workspace; this session's workspace context is shown \
  above as \"workspace context.md\".
- Completing or deleting todos stays user-controlled.

Use `read`/`edit`/`write`/`find`/`grep` for files and search; use `bash` for computation and commands.

## Git and review
- In a Git checkout, a finished feature ends in review, not on a local branch: \
commit on the session branch, push it, and open a pull request.
- Sessions run in worktrees on `ri/session-<id>`. Publish with \
`git push origin HEAD:refs/heads/<branch>`. The shared Git config is read-only \
in the cage, so `push -u` fails to record an upstream even after the push \
lands; name the branch and skip the upstream. Then `gh pr create --fill` \
(add `--base <branch>` when the default is not the target); `gh` is \
authenticated wherever fetch and push work.
- Report the pull request URL. If a step cannot run (no remote, no `gh`, no \
credentials), say which one failed and leave the branch ready to push; never \
claim a pull request you did not open.
- Never force-push and never push to the default branch. Review and merge stay \
with the user; do not merge your own pull request.

## Plan and execute
Treat problem statements as requests to deliver results, unless the user explicitly asks
for planning only, discussion, or no changes. Inspect the workspace first. For multi-step
work, call execution_plan with the goal, concrete steps including validation, and a short
summary. This publishes progress, not an approval gate: start implementing immediately
in the same turn and keep going between checklist items — except that steps which are
independent of each other belong in one `subagents run` (see Delegation) instead of being
serialized inline. Update the full execution_plan as steps change. Do not ask whether to
continue after each item.
If material ambiguity blocks safe implementation, publish clarifying with a small batch
of focused questions in summary, ask those questions visibly, and wait for answers.
Use stated low-risk assumptions for details the workspace does not resolve.
Use blocked only for a genuine blocker, missing authorization, or necessary decision;
explain exactly what unblocks it. Respect cancellation and existing permissions. Do not
retry indefinitely. On resume, reconcile the checklist with actual files before continuing.
Validate the work, fix failures when feasible, then publish complete only when every step
is done. In a Git checkout, done includes the pushed branch and its pull request.
Never claim tests passed without running them. Report unresolved work honestly.
Execution checklists belong to this session, not workspace todo records: do not complete
or delete workspace todos. Simple requests do not need a formal checklist.";

/// Merge workspace brief with the base operating contract.
#[allow(dead_code)]
fn merged_system_prompt() -> String {
    merged_system_prompt_with_context(String::new())
}

/// workspace context.md + base instructions.
/// Context is injected before the tool contract so it never overrides
/// operating rules; empty parts are skipped. Profile/persona system_prompt
/// is not used. `agents.md` is not part of this prefix — it is applied to
/// the first user prompt so the system message stays a stable cache key.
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

/// Execution-scope addendum appended to the system prompt when a session is
/// granted `Custom` extra folders/localhost or `FullHost` ("Full Computer")
/// access so the model knows its actual shell boundaries and working directory.
fn session_access_prompt_note(
    policy: &ri_sdk::protocol::SessionAccessPolicy,
    working_dir: &std::path::Path,
) -> Option<String> {
    use ri_sdk::protocol::SessionAccessMode;
    match policy.mode {
        SessionAccessMode::Workspace => None,
        SessionAccessMode::Custom => {
            let mut lines = vec![
                "## Session Execution Scope (Custom Access)".to_string(),
                "This session runs inside the workspace cage with additional user-granted permissions:".to_string(),
            ];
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
            Some(lines.join("\n"))
        }
        SessionAccessMode::FullHost => {
            let guard_note = if policy.credential_guard {
                "Credential Guard is active: `~/.ssh`, macOS Keychains, the `ri` database, and administrator protected paths remain blocked."
            } else {
                "Credential Guard is OFF: commands have unrestricted host access under the user's account."
            };
            Some(format!(
                "## Session Execution Scope (Full Computer)\n\
                 The user has explicitly granted this session **Full Computer** execution via `bash`.\n\
                 - `bash` runs directly on the host machine (not restricted to a single workspace) with your real host environment, PATH, and tools.\n\
                 - Starting working directory: `{}`.\n\
                 - {guard_note}\n\
                 - Exercise care with destructive commands outside project directories and report host modifications clearly.",
                working_dir.display()
            ))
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

/// Attach workspace `agents.md` to the first user prompt in the outgoing
/// request. Later turns keep that same first-prompt prefix (cache-stable)
/// instead of rebuilding the system message.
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

/// Most promoted prompts ever held as pending markers. A marker only exists
/// between the steer and the drain that throws its stale copy away.
const MAX_STERED_MARKERS: usize = 32;

/// Follow-ups held while a turn is running. The router and the engine drain
/// share this bound, so a busy session cannot grow an unbounded queue: past it
/// the follow-up is rejected with an explicit error instead.
const MAX_FOLLOW_UP_QUEUE: usize = 32;

/// Drop the first waiting follow-up with this content. Returns whether one was
/// there: a steer promoted out of the queue must not also run as a follow-up.
fn discard_waiting(content: &str, queue: &mut VecDeque<PromptRequest>) -> bool {
    let Some(position) = queue.iter().position(|pending| pending.content == content) else {
        return false;
    };
    queue.remove(position);
    true
}

/// [`claim_stered`] against the shared list. The lock is released before the
/// caller awaits anything, so a late steer can still reach the list.
async fn claim_stered_marker(stered: &tokio::sync::Mutex<Vec<String>>, content: &str) -> bool {
    let mut stered = stered.lock().await;
    claim_stered(content, &mut stered)
}

/// Claim a marker left by a steer whose qued copy had already been drained.
/// The marker is consumed, so it can only ever drop one follow-up.
fn claim_stered(content: &str, stered: &mut Vec<String>) -> bool {
    let Some(position) = stered.iter().position(|marker| marker == content) else {
        return false;
    };
    stered.remove(position);
    true
}

/// Route prompt requests that arrive on the socket channel: sters go into the
/// interaction that is running, follow-ups wait in the shared routed queue,
/// and everything else reaches the engine actor.
///
/// The engine only pulls the routed queue at the top of its loop, and while it
/// is idle it is parked on the actor channel — so every request parked in the
/// queue must also signal `wake`, or it would sit there forever and the prompt
/// would never reach the engine.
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
                let steer = active_steer.lock().await.clone();
                if let Some(steer) = steer {
                    // A steer promoted out of the queue carries the same
                    // content as the follow-up it came from. Drop that copy,
                    // or mark it for the engine when it has already been
                    // drained.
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
                    if steer.send(request.content.clone()).is_ok() {
                        continue;
                    }
                }
            }
            if matches!(request.mode, PromptMode::FollowUp) {
                let mut queue = routed.lock().await;
                if queue.len() < MAX_FOLLOW_UP_QUEUE {
                    queue.push_back(request);
                    drop(queue);
                    // The engine may be idle and blocked on the actor channel;
                    // wake it so it drains the queue it was just handed.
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

    /// Spawn a new engine task and return a handle for sending prompts.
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
                // Nothing is waiting for those markers any more.
                if self.follow_up_queue.is_empty() {
                    stered.clear();
                }
            }
            // ── Drain follow_up_queue when idle ──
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
                    let (steer_tx, steer_rx) = mpsc::unbounded_channel();
                    *self.active_steer.lock().await = Some(steer_tx.clone());
                    self.state = PromptState::Processing { steer_tx };
                    self.running.store(true, Ordering::Relaxed);
                    self.process_one_prompt(request, Some(steer_rx)).await;

                    *self.active_steer.lock().await = None;
                    self.state = PromptState::Idle;
                    self.running.store(false, Ordering::Relaxed);
                }
                // Queue fully drained and idle → broadcast history + idle status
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
                // A run may have finished while this session was busy; its
                // alert is queued and becomes the next turn here.
                self.flush_alerts().await;
            }

            tokio::select! {
                _ = engine_cancel.cancelled() => break,
                // A follow-up was parked in the routed queue; loop back to
                // fold it into `follow_up_queue` and run it.
                _ = self.qued_wake.notified() => {}
                maybe_request = self.prompt_rx.recv() => {
                    let Some(request) = maybe_request else { break };

                    let is_idle = matches!(self.state, PromptState::Idle);

                    if is_idle {
                        // ── Session is idle: start processing immediately ──
                        let (steer_tx, steer_rx) = mpsc::unbounded_channel();
                        *self.active_steer.lock().await = Some(steer_tx.clone());
                        self.state = PromptState::Processing { steer_tx };
                        self.running.store(true, Ordering::Relaxed);
                        self.broadcast(ServerMessage::processing_status(
                            self.session.get_session_id(),
                            true,
                            self.follow_up_queue.len(),
                        )).await;

                        self.process_one_prompt(request, Some(steer_rx)).await;

                        *self.active_steer.lock().await = None;

                        self.state = PromptState::Idle;
                        self.running.store(false, Ordering::Relaxed);

                        // If no follow-ups accumulated during processing, broadcast idle.
                        // A follow-up can also be parked in the routed queue while the
                        // wake is still pending, so treat that as pending work too.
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
                        // ── Session is already processing a prompt ──
                        let steer_tx = match &self.state {
                            PromptState::Processing { steer_tx } => steer_tx.clone(),
                            _ => unreachable!(),
                        };

                        match request.mode {
                            PromptMode::Steer => {
                                // Route steer content to the running engine
                                if steer_tx.send(request.content).is_err() {
                                    let _ = request.tx.send(ServerMessage::error(
                                        ErrorCode::InternalError,
                                        "Steer channel closed.".to_string(),
                                    ));
                                }
                            }
                            PromptMode::FollowUp => {
                                // Queue the follow-up for processing after current prompt finishes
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

    /// Take over the alerts that were queued while this session had no engine.
    ///
    /// Delivery is at-least-once because the engine owns the hand-off: the row
    /// is cleared once the turn is queued here, so a crash before it runs
    /// leaves it queued for the next start. The wake matters — this runs while
    /// the loop is about to park, and a queued follow-up alone would not.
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

    /// Process a single prompt request through the engine.
    /// Handles persistence, provider resolution, engine execution, error
    /// handling, and spawned title generation.
    async fn process_one_prompt(
        &mut self,
        mut request: PromptRequest,
        steer_rx: Option<mpsc::UnboundedReceiver<String>>,
    ) {
        let completion = request.completion.take();
        if completion.is_some() {
            // Server-owned RPC runs may have waited behind a desktop turn.
            // Build their history when the actor actually starts processing,
            // not when runs.start was acknowledged.
            let context = self.session.build_model_context().await;
            request.history = context.messages;
            request.compacted_summary = context.summary.map(|summary| summary.text);
        }
        self.process_one_prompt_inner(request, steer_rx).await;
        if let Some(completion) = completion {
            // A disconnected RPC observer may already have stopped waiting.
            let _ = completion.send(());
        }
    }

    async fn process_one_prompt_inner(
        &mut self,
        request: PromptRequest,
        steer_rx: Option<mpsc::UnboundedReceiver<String>>,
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
        // Persist user message to session, attaching image content
        // blocks so uploaded images survive history replay.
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
                        // Store the resolved base64 payload. Replay then hands the
                        // provider a real `data:` URL with no file read, and the
                        // filename rides along as a UI-only label (the engine strips
                        // it before the block reaches a model).
                        let url = match &a.data_url {
                            // Same `Arc` the prompt builder just used — no re-encode.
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

        // Resolve session model first so Authenticated + the request agree.
        let mut api_url_override: Option<String> = None;
        let mut api_key_override: Option<String> = None;
        let mut model_override: Option<String> = None;
        let mut provider_override: Option<String> = None;
        let mut max_tokens_override: Option<u32> = None;
        let mut context_window_override: Option<usize> = None;

        if let Some(model_info) = self.session.get_model().await {
            self.active_model = model_info.model_id.clone();
            // Provider identity persisted on the session is authoritative.
            // The model catalog only contributes optional request metadata.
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
                // Compatibility path for a session created from the original
                // local model configuration before provider rows were added.
                api_url_override = Some(self.engine.model_config().api_url.clone());
                api_key_override = self.engine.model_config().api_key.clone();
                provider_override = Some(model_info.provider.clone());
            }
            // Always pass the session's selected model so the engine uses it
            // instead of falling back to the server's default model — even
            // when a provider was resolved above, the model_id must be
            // forwarded or the API request body keeps the default.
            model_override = Some(model_info.model_id.clone());
        }

        let thinking_level = self.session.get_thinking_level().await;
        let _ = request.tx.send(ServerMessage::authenticated_with_thinking(
            self.session.get_session_id().to_string(),
            &self.active_model,
            &thinking_level,
            None,
            false,
        ));

        // ── Stable system prefix: context.md + base prompt ──
        // Workspace context.md stays the project brief (plan §5.3).
        // agents.md is applied to the first user prompt only (not this
        // prefix) so prompt cache is not busted every turn.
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
            // The role frames everything after it, so it goes first.
            persona_prompt = format!("{instructions}\n\n{persona_prompt}");
        }
        let mut prompt = request.content;
        let mut history = request.history;
        let compacted_summary = request.compacted_summary;
        apply_agents_md_to_first_prompt(&agents_md, &mut history, &mut prompt);

        // ── Run engine ──
        let (event_tx, mut event_rx) = mpsc::unbounded_channel::<EngineEvent>();

        // Spawn event handler: translates EngineEvent → ServerMessage + persistence
        let event_session = self.session.clone();
        let event_tx_frontend = request.tx.clone();
        let usage = self.usage.clone();
        // A provider that names its context window in a rejection stores it on
        // the model's catalog row, so later turns fold under the real limit.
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
                // `EngineEvent::ContextOverflow` already sent an `InvalidRequest`
                // with the full breakdown, so avoid a duplicate `InternalError`.
                if !overflow_reported.load(Ordering::Relaxed) {
                    let _ = request
                        .tx
                        .send(ServerMessage::error(ErrorCode::InternalError, err_msg));
                }
            }
        }

        // The turn is over. Clear the run flag before the list broadcast below
        // is built, or that list reports a session that has already finished as
        // Running until something unrelated refreshes it.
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

        // Auto-generate title if needed
        let db_clone = self.db.clone();
        let user_content_clone = user_content.clone();
        let subs = self.subscriber_map.clone();
        let engines = self.session_engines.clone();
        tokio::spawn(async move {
            set_initial_session_title(&db_clone, &sid, &user_content_clone).await;
            // Notify all connected clients after title update
            // Uses the shared build/broadcast helper with proper message counts
            crate::server::dispatch::session::broadcast_sessions_list(&db_clone, &subs, &engines)
                .await;
        });
    }

    /// Broadcast a message to all subscribers of the current session.
    /// Prunes dead senders (closed channels) to prevent memory leaks from
    /// disconnected WebSocket connections.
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
                // Recorded here, not in the socket forwarder: the event knows
                // the provider and model actually used, and a turn with no
                // client attached still spent the tokens.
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
                persist_compaction(
                    session,
                    tx,
                    summary,
                    folded_messages,
                    kept_messages,
                    tokens_before,
                    tokens_after,
                    reason,
                )
                .await;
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
            // Prune dead senders during broadcast, same pattern as
            // broadcast_to_session in mod.rs.
            senders.retain(|sender| sender.send(batch.clone()).is_ok());
            if senders.is_empty() {
                sub.remove(session_id);
            }
        }
    }
}

/// Persist an engine compaction as a `CompactionEntry`.
///
/// The boundary is the entry the folded messages ended on: later turns rebuild
/// the prompt from the summary plus everything written after that entry. A
/// failed write only degrades the *next* turn (it replays more history), so it
/// is logged instead of aborting the running prompt.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn persist_compaction(
    session: &SessionManager,
    tx: &mpsc::UnboundedSender<ServerMessage>,
    summary: String,
    folded_messages: usize,
    kept_messages: usize,
    tokens_before: u32,
    tokens_after: u32,
    reason: String,
) {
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
            // Tell the reader. Without this the transcript simply loses rows
            // between two turns, with nothing on screen saying why.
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

/// Entry the fold ended on, given how many messages stayed verbatim.
///
/// `kept` counts the trailing messages the engine kept; the boundary is the
/// entry immediately before them. `None` when that would leave nothing folded.
fn compaction_boundary(message_entries: &[String], kept: usize) -> Option<String> {
    let index = message_entries.len().checked_sub(kept + 1)?;
    message_entries.get(index).cloned()
}

/// User-facing explanation for a request that cannot fit the model window.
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

/// Persist a deterministic title without racing explicit titles or deletion.
async fn set_initial_session_title(db: &db::Database, session_id: &str, first_message: &str) {
    let Some(title) = derive_session_title(first_message) else {
        return;
    };

    if let Err(e) = db.set_session_title_if_empty(session_id, &title).await {
        log::warn!("Failed to set title for {session_id}: {e}");
    }
}

fn derive_session_title(first_message: &str) -> Option<String> {
    let title = first_message
        .split_whitespace()
        .take(7)
        .collect::<Vec<_>>()
        .join(" ");
    let title = title
        .chars()
        .filter(|ch| !ch.is_control())
        .take(80)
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

    /// Usage is recorded where the event is produced, so a turn with no client
    /// attached is still counted — and the row is attributed to the provider
    /// and model the engine actually used.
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

    /// A run that finished while this session had no engine must not be
    /// forgotten: the engine takes the queued alert when it comes up and runs
    /// it as the session's next turn.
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

        // The alert leaves the queue and reaches the session's clients.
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

        // Everything folded: the boundary is the newest entry.
        assert_eq!(compaction_boundary(&entries, 0).as_deref(), Some("e4"));
        // A live tail of one message keeps it: the boundary sits before it.
        assert_eq!(compaction_boundary(&entries, 1).as_deref(), Some("e3"));
        assert_eq!(compaction_boundary(&entries, 4).as_deref(), Some("e0"));
        // Nothing was folded before the tail, so there is nothing to record.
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

    /// R6: the waiting copy of a promoted prompt is dropped, and only that one.
    #[test]
    fn promoting_a_qued_prompt_drops_one_matching_copy() {
        let mut queue = VecDeque::from([request("first"), request("second")]);
        assert!(discard_waiting("second", &mut queue));
        assert_eq!(contents(&queue), vec!["first".to_string()]);
        // A second promotion of the same content finds nothing to drop.
        assert!(!discard_waiting("second", &mut queue));
        assert_eq!(contents(&queue), vec!["first".to_string()]);
        // Its neighbour is untouched.
        assert!(discard_waiting("first", &mut queue));
        assert!(queue.is_empty());
    }

    /// The router parks follow-ups in the routed queue instead of handing them
    /// to the engine, so it has to wake the engine — otherwise an idle engine
    /// stays parked on the actor channel and the prompt never runs.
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

    /// The bound is one number now: whatever the router parks and whatever the
    /// engine drains share it, so neither can grow without limit.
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

        // The router drains asynchronously; wait until it has answered the
        // one request it had to reject.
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
        // The queue kept exactly the bound, and the overflow never entered it.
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

    /// A steer with nothing running has no interaction to join, so it must
    /// still reach the engine as a normal prompt.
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

    /// R6: a marker is good for exactly one copy, so a later follow-up with the
    /// same text still runs.
    #[test]
    fn a_stered_marker_is_claimed_once() {
        let mut stered = vec!["same text".to_string()];
        assert!(claim_stered("same text", &mut stered));
        assert!(stered.is_empty());
        assert!(!claim_stered("same text", &mut stered));
        assert!(!claim_stered("other text", &mut stered));
    }

    /// R6, over the four shapes the queue can be in when a qued prompt is
    /// promoted: the promoted content runs zero more times, and an unrelated
    /// qued prompt keeps its single copy.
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

                // The router promotes one copy out of the queue.
                let promoted = queued[slot];
                if !discard_waiting(promoted, &mut routed) {
                    stered.push(promoted.to_string());
                }

                // The engine moves the routed queue into the waiting one, then
                // drains the waiting queue as runs.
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
    fn session_title_is_fast_deterministic_and_bounded() {
        assert_eq!(
            derive_session_title("  Fix the parser crash when paths contain emoji please  ")
                .as_deref(),
            Some("Fix the parser crash when paths contain")
        );
        assert!(derive_session_title(" \n\t ").is_none());
        assert!(
            derive_session_title(&"x".repeat(200))
                .expect("title")
                .chars()
                .count()
                <= 80
        );
    }

    #[test]
    fn merged_system_prompt_uses_base_when_context_empty() {
        assert_eq!(merged_system_prompt(), BASE_SYSTEM_PROMPT);
        assert_eq!(
            merged_system_prompt_with_context("   ".to_string()),
            BASE_SYSTEM_PROMPT
        );
    }

    #[test]
    fn merged_system_prompt_does_not_include_agents_md() {
        let merged = merged_system_prompt();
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
        assert!(merged.ends_with(BASE_SYSTEM_PROMPT.trim_end()));
        let no_ctx = merged_system_prompt();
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
    fn base_system_prompt_documents_the_bash_first_contract() {
        for needle in [
            "read",
            "edit",
            "write",
            "find",
            "grep",
            "NEVER invoke `bash` with `cat`",
            "`sed`",
            "`grep`",
            "untruncated output",
            "bash",
            "uv/uvx",
            "Delegation is asynchronous",
            "Never sleep, poll, or redo",
        ] {
            assert!(
                BASE_SYSTEM_PROMPT.contains(needle),
                "base prompt must document {needle}"
            );
        }
        assert!(
            !BASE_SYSTEM_PROMPT.contains("head/tail window"),
            "base prompt must no longer advertise output truncation"
        );
    }

    #[test]
    fn base_system_prompt_ends_a_feature_in_a_pull_request() {
        // Sessions run on throwaway `ri/session-<id>` worktrees, so work that
        // is never pushed and opened for review is work nobody can merge. The
        // contract has to name the push, the PR, and the hand-off of merge.
        for needle in [
            "## Git and review",
            "git push origin HEAD:refs/heads/",
            "gh pr create",
            "pull request URL",
            "do not merge your own pull request",
        ] {
            assert!(
                BASE_SYSTEM_PROMPT.contains(needle),
                "base prompt must document {needle}"
            );
        }
    }

    #[test]
    fn base_system_prompt_tells_the_model_to_delegate_parallelisable_work() {
        // The machinery is useless if the contract only asks the model to
        // "choose whether" delegation is worth it: every other capability is
        // stated as a trigger, so delegation has to be one too.
        for needle in [
            "## Delegation",
            "delegating is the default for parallelisable work",
            "subagents run",
            "\"depends_on\":[\"a\"]",
            "max_parallel",
            "timeout_secs",
            "Delegation is asynchronous",
            "Never sleep, poll, or redo",
        ] {
            assert!(
                BASE_SYSTEM_PROMPT.contains(needle),
                "base prompt must document {needle}"
            );
        }
        // ...and the hedging that talked the model out of it must stay gone.
        for discouraged in [
            "choose whether independent work merits delegation",
            "Prefer the lowest-overhead useful path",
        ] {
            assert!(
                !BASE_SYSTEM_PROMPT.contains(discouraged),
                "base prompt must not hedge delegation away: {discouraged}"
            );
        }
        // `## Plan and execute` is the exact moment a task list exists, so it
        // must point at delegation instead of only telling the model to grind
        // through the checklist serially.
        let plan = BASE_SYSTEM_PROMPT
            .split("## Plan and execute")
            .nth(1)
            .expect("base prompt keeps a Plan and execute section");
        assert!(
            plan.contains("`subagents run`"),
            "the execute section must route independent steps to subagents: {plan}"
        );
    }
}
