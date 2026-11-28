//! Server contract for a new session in a workspace that already exists.
//! The expected outcome is a diff against the rows from before the request.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use ri_sdk::config::ModelConfig;
use ri_sdk::protocol::{ClientMessage, ErrorCode, ServerMessage};
use ri_sdk::registry::ToolRegistry;
use ri_session::SessionManager;
use tempfile::TempDir;
use tokio::sync::{mpsc, RwLock};

use super::session::direct_tool_working_dir;
use super::workspaces::handle_newsession_in_workspace;
use crate::server::db::message::{MessageRepository, MessageRow};
use crate::server::db::session::SessionRepository;
use crate::server::db::Database;
use crate::server::session_engine::SessionEngineHandle;
use crate::server::session_hub::SessionHub;
use crate::server::types::{ActiveModelState, ActiveProfileState};
use crate::workspaces::WorkspaceStore;

struct World {
    runtime: crate::runtime_config::RuntimeConfig,
    cwd: PathBuf,
    db: Arc<Database>,
    store: WorkspaceStore,
    tool_registry: Arc<ToolRegistry>,
    http_client: reqwest::Client,
    model_config: ModelConfig,
    api_key: Option<String>,
    sessions: SessionHub,
    session_engines: Arc<RwLock<HashMap<String, SessionEngineHandle>>>,
    subscribers: Arc<RwLock<HashMap<String, Vec<mpsc::UnboundedSender<ServerMessage>>>>>,
    usage_store: crate::usage_tracking::UsageStore,
    cage_coordinator: Arc<crate::cage::CageCoordinator>,
    tx: mpsc::UnboundedSender<ServerMessage>,
    rx: mpsc::UnboundedReceiver<ServerMessage>,
}

impl World {
    async fn open() -> (Self, TempDir) {
        let dir = TempDir::new().unwrap();
        let db = Arc::new(
            Database::open(&dir.path().join("session-in-workspace.db"))
                .await
                .unwrap(),
        );
        let store = WorkspaceStore::new(db.pool().clone(), dir.path().join("workspace-files"));
        let (tx, rx) = mpsc::unbounded_channel();
        let usage_store = crate::usage_tracking::UsageStore::new(db.pool().clone()).await;
        let world = Self {
            runtime: Default::default(),
            cwd: dir.path().to_path_buf(),
            db,
            store,
            tool_registry: Arc::new(ToolRegistry::new()),
            http_client: reqwest::Client::builder()
                .no_proxy()
                .build()
                .expect("test HTTP client"),
            model_config: ModelConfig::default(),
            api_key: None,
            sessions: SessionHub::new(),
            session_engines: Arc::new(RwLock::new(HashMap::new())),
            subscribers: Arc::new(RwLock::new(HashMap::new())),
            usage_store,
            cage_coordinator: Arc::new(crate::cage::CageCoordinator::new(
                crate::cage::CageConfig {
                    scratch_dir: dir.path().join("scratch"),
                    ..crate::cage::CageConfig::default()
                },
            )),
            tx,
            rx,
        };
        (world, dir)
    }

    /// A dispatch context shaped like the socket loop's, so tests exercise the
    /// same message path (including any work it detaches).
    fn client_message_ctx(&self) -> crate::server::types::ClientMessageContext<'_> {
        crate::server::types::ClientMessageContext {
            runtime: Arc::new(self.runtime.clone()),
            tx: &self.tx,
            tool_registry: self.tool_registry.clone(),
            http_client: self.http_client.clone(),
            model_config: self.model_config.clone(),
            api_key: self.api_key.clone(),
            sessions: self.sessions.clone(),
            cwd: &self.cwd,
            db: self.db.clone(),
            subscribers: self.subscribers.clone(),
            session_engines: self.session_engines.clone(),
            usage_store: self.usage_store.clone(),
            cage_coordinator: self.cage_coordinator.clone(),
            edit_handle: None,
        }
    }

    fn ctx(&self) -> super::session::DispatchCtx<'_> {
        super::session::DispatchCtx {
            runtime: &self.runtime,
            tx: &self.tx,
            tool_registry: &self.tool_registry,
            http_client: &self.http_client,
            model_config: &self.model_config,
            api_key: &self.api_key,
            sessions: &self.sessions,
            cwd: &self.cwd,
            db: &self.db,
            session_engines: &self.session_engines,
            subscribers: &self.subscribers,
            usage_store: &self.usage_store,
            cage_coordinator: &self.cage_coordinator,
        }
    }

    async fn create_in(
        &mut self,
        workspace_id: &str,
        current: &mut Option<Arc<SessionManager>>,
        model: &mut ActiveModelState,
        profile: &mut ActiveProfileState,
    ) -> Vec<ServerMessage> {
        // Keep the harness independent of the host's system git config.
        unsafe {
            std::env::set_var("GIT_CONFIG_NOSYSTEM", "1");
            std::env::set_var("GIT_CONFIG_GLOBAL", "/dev/null");
        }
        {
            let ctx = self.ctx();
            handle_newsession_in_workspace(&ctx, current, model, profile, workspace_id.to_string())
                .await;
        }
        let mut messages = Vec::new();
        while let Ok(message) = self.rx.try_recv() {
            messages.push(message);
        }
        messages
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct SessionSnap {
    workspace_id: String,
    messages: Vec<(
        ri_sdk::message::EntryKind,
        ri_sdk::message::MessageRole,
        String,
    )>,
}

async fn session_snap(db: &Database) -> BTreeMap<String, SessionSnap> {
    let mut snap = BTreeMap::new();
    for id in db.get_session_ids().await.unwrap() {
        let workspace_id = db.get_session_workspace(&id).await.unwrap_or_default();
        let messages = db
            .get_messages(&id)
            .await
            .unwrap()
            .into_iter()
            .map(|message| (message.entry_type, message.role, message.content))
            .collect();
        snap.insert(
            id,
            SessionSnap {
                workspace_id,
                messages,
            },
        );
    }
    snap
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct WorkspaceSnap {
    archived: bool,
    context: String,
    root: String,
}

async fn workspace_snap(store: &WorkspaceStore) -> BTreeMap<String, WorkspaceSnap> {
    let mut snap = BTreeMap::new();
    for summary in store.summaries().await.unwrap() {
        let row = store.workspaces().get(&summary.id).await.unwrap().unwrap();
        snap.insert(
            summary.id,
            WorkspaceSnap {
                archived: row.archived_at.is_some(),
                context: row.context_md,
                root: row.root_dir,
            },
        );
    }
    snap
}

async fn add_session(db: &Database, id: &str, workspace_id: &str, content: &str) {
    db.ensure_session_in_workspace(id, workspace_id)
        .await
        .unwrap();
    let message = MessageRow {
        entry_id: format!("entry-{id}"),
        parent_id: id.to_string(),
        entry_type: ri_sdk::message::EntryKind::Message,
        role: ri_sdk::message::MessageRole::User,
        content: content.into(),
        tool_calls_json: None,
        tool_call_id: None,
        reasoning: None,
        tool_presentation_json: None,
        tool_success: None,
        label: None,
        thinking_level: None,
        provider: None,
        model_id: None,
        agent_id: None,
        summary: None,
        branch_session_id: None,
        message_count: None,
        name: None,
        entry_index: 0,
    };
    db.append_message(id, 0, &message).await.unwrap();
}

fn fresh_model(config: &ModelConfig) -> ActiveModelState {
    ActiveModelState::from_model_config(config)
}

fn fresh_profile() -> ActiveProfileState {
    ActiveProfileState::new()
}

fn authenticated_ids(messages: &[ServerMessage]) -> Vec<String> {
    messages
        .iter()
        .filter_map(|message| match message {
            ServerMessage::Authenticated { session_id, .. } => Some(session_id.clone()),
            _ => None,
        })
        .collect()
}

fn chat_rows(
    messages: &[(
        ri_sdk::message::EntryKind,
        ri_sdk::message::MessageRole,
        String,
    )],
) -> Vec<&(
    ri_sdk::message::EntryKind,
    ri_sdk::message::MessageRole,
    String,
)> {
    messages
        .iter()
        .filter(|(entry_type, role, _)| {
            *entry_type == ri_sdk::message::EntryKind::Message
                && matches!(
                    role,
                    ri_sdk::message::MessageRole::User
                        | ri_sdk::message::MessageRole::Assistant
                        | ri_sdk::message::MessageRole::Tool
                )
        })
        .collect()
}

fn chat_roles(messages: &[ServerMessage]) -> Vec<ri_sdk::message::MessageRole> {
    let mut roles = Vec::new();
    for message in messages {
        if let ServerMessage::HistoryBatch { entries, .. } = message {
            for entry in entries {
                if matches!(
                    entry.role,
                    ri_sdk::message::MessageRole::User
                        | ri_sdk::message::MessageRole::Assistant
                        | ri_sdk::message::MessageRole::Tool
                ) {
                    roles.push(entry.role);
                }
            }
        }
    }
    roles
}

fn listed(messages: &[ServerMessage], session_id: &str) -> Option<(String, usize)> {
    for message in messages {
        if let ServerMessage::SessionsList { sessions } = message {
            if let Some(session) = sessions
                .iter()
                .find(|session| session.session_id == session_id)
            {
                return Some((session.workspace_id.clone(), session.message_count));
            }
        }
    }
    None
}

fn new_session_id(
    before: &BTreeMap<String, SessionSnap>,
    after: &BTreeMap<String, SessionSnap>,
) -> String {
    let mut added: Vec<_> = after
        .keys()
        .filter(|id| !before.contains_key(*id))
        .cloned()
        .collect();
    assert_eq!(added.len(), 1, "one new session id, got {added:?}");
    added.pop().unwrap()
}

fn assert_unchanged_rows(
    before_sessions: &BTreeMap<String, SessionSnap>,
    after_sessions: &BTreeMap<String, SessionSnap>,
    before_workspaces: &BTreeMap<String, WorkspaceSnap>,
    after_workspaces: &BTreeMap<String, WorkspaceSnap>,
) {
    assert_eq!(before_workspaces, after_workspaces);
    for (id, previous) in before_sessions {
        assert_eq!(after_sessions.get(id), Some(previous));
    }
}

async fn register_dir(parent: &Path, name: &str) -> PathBuf {
    let path = parent.join(name);
    std::fs::create_dir_all(&path).unwrap();
    std::fs::canonicalize(path).unwrap()
}

#[tokio::test]
async fn p5_server_binds_the_new_session_to_the_existing_workspace() {
    let (mut world, dir) = World::open().await;
    let alpha_dir = register_dir(dir.path(), "alpha").await;
    let general_dir = register_dir(dir.path(), "general-root").await;
    let alpha = world
        .store
        .workspaces()
        .create_at_path(alpha_dir.to_str().unwrap(), Some("Alpha"))
        .await
        .unwrap();
    world
        .store
        .context()
        .save(&alpha.id, "alpha brief")
        .await
        .unwrap();
    let beta_dir = register_dir(dir.path(), "beta").await;
    let beta = world
        .store
        .workspaces()
        .create_at_path(beta_dir.to_str().unwrap(), Some("Beta"))
        .await
        .unwrap();
    world
        .store
        .context()
        .save(&beta.id, "beta brief")
        .await
        .unwrap();
    let loose = world
        .store
        .workspaces()
        .create("Loose", None, None)
        .await
        .unwrap();
    world.store.ensure_seeded().await.unwrap();
    world
        .store
        .workspaces()
        .set_root_dir("general", general_dir.to_str().unwrap())
        .await
        .unwrap();
    world
        .store
        .context()
        .save("general", "general brief")
        .await
        .unwrap();
    add_session(&world.db, "prior-a", &alpha.id, "stay-a").await;
    add_session(&world.db, "prior-b", &beta.id, "stay-b").await;

    let loose_row = world
        .store
        .workspaces()
        .get(&loose.id)
        .await
        .unwrap()
        .unwrap();
    assert!(
        loose_row.root_dir.is_empty(),
        "loose partition has no directory"
    );
    assert!(
        loose_row.context_md.is_empty(),
        "loose partition has no context"
    );
    assert_eq!(
        world
            .store
            .workspaces()
            .get(&alpha.id)
            .await
            .unwrap()
            .unwrap()
            .context_md,
        "alpha brief"
    );

    let cases = [
        (alpha.id.as_str(), "alpha brief", Some(alpha_dir.as_path())),
        (loose.id.as_str(), "", None),
        ("general", "general brief", Some(general_dir.as_path())),
    ];
    let mut saw_directory = false;
    let mut saw_no_directory = false;
    let mut saw_general = false;
    let mut first_alpha: Option<String> = None;

    for (workspace_id, context, directory) in cases {
        let before_sessions = session_snap(&world.db).await;
        let before_workspaces = workspace_snap(&world.store).await;
        let mut current = Some(Arc::new(SessionManager::create(
            world.db.pool().clone().into(),
            &world.cwd,
            Some("prior-a"),
            None,
        )));
        let mut model = fresh_model(&world.model_config);
        let mut profile = fresh_profile();
        let replies = world
            .create_in(workspace_id, &mut current, &mut model, &mut profile)
            .await;
        let after_sessions = session_snap(&world.db).await;
        let after_workspaces = workspace_snap(&world.store).await;
        assert_unchanged_rows(
            &before_sessions,
            &after_sessions,
            &before_workspaces,
            &after_workspaces,
        );
        let created = new_session_id(&before_sessions, &after_sessions);
        assert_eq!(
            after_sessions
                .get(&created)
                .map(|session| session.workspace_id.as_str()),
            Some(workspace_id)
        );
        assert!(chat_rows(&after_sessions[&created].messages).is_empty());
        assert_eq!(
            world.db.load_session_workspace_context(&created).await,
            context
        );
        let working = direct_tool_working_dir(&world.db, current.as_ref())
            .await
            .unwrap();
        match directory {
            Some(expected) => assert_eq!(working, expected),
            None => assert_eq!(working, world.cwd),
        }
        assert_ne!(working, beta_dir);
        assert_eq!(authenticated_ids(&replies), vec![created.clone()]);
        assert!(chat_roles(&replies).is_empty());
        assert_eq!(
            listed(&replies, &created),
            Some((
                workspace_id.to_string(),
                after_sessions[&created].messages.len()
            ))
        );
        assert_eq!(listed(&replies, "prior-a"), Some((alpha.id.clone(), 1)));
        assert!(
            replies
                .iter()
                .all(|message| !matches!(message, ServerMessage::Error { .. })),
            "a live workspace does not refuse: {replies:?}"
        );
        assert_eq!(current.unwrap().get_session_id(), created);
        if workspace_id == alpha.id {
            saw_directory = true;
            first_alpha = Some(created);
        } else if workspace_id == loose.id {
            saw_no_directory = true;
        } else {
            saw_general = true;
        }
    }
    assert!(saw_directory && saw_no_directory && saw_general);

    let before_sessions = session_snap(&world.db).await;
    let before_workspaces = workspace_snap(&world.store).await;
    let mut current = None;
    let mut model = fresh_model(&world.model_config);
    let mut profile = fresh_profile();
    let replies = world
        .create_in(&alpha.id, &mut current, &mut model, &mut profile)
        .await;
    let after_sessions = session_snap(&world.db).await;
    assert_unchanged_rows(
        &before_sessions,
        &after_sessions,
        &before_workspaces,
        &workspace_snap(&world.store).await,
    );
    let second = new_session_id(&before_sessions, &after_sessions);
    let first = first_alpha.unwrap();
    assert_ne!(second, first);
    assert_eq!(after_sessions[&second].workspace_id, alpha.id);
    assert!(chat_rows(&after_sessions[&first].messages).is_empty());
    assert!(chat_rows(&after_sessions[&second].messages).is_empty());
    assert_eq!(
        after_sessions["prior-a"].messages,
        vec![(
            ri_sdk::message::EntryKind::Message,
            ri_sdk::message::MessageRole::User,
            "stay-a".into(),
        )]
    );
    assert_eq!(authenticated_ids(&replies), vec![second]);
}

#[tokio::test]
async fn p6_missing_or_archived_workspace_creates_nothing() {
    let (mut world, dir) = World::open().await;
    let alpha_dir = register_dir(dir.path(), "alpha").await;
    let alpha = world
        .store
        .workspaces()
        .create_at_path(alpha_dir.to_str().unwrap(), Some("Alpha"))
        .await
        .unwrap();
    let archived_dir = register_dir(dir.path(), "archived").await;
    let archived = world
        .store
        .workspaces()
        .create_at_path(archived_dir.to_str().unwrap(), Some("Old"))
        .await
        .unwrap();
    world
        .store
        .workspaces()
        .archive(&archived.id)
        .await
        .unwrap();
    add_session(&world.db, "prior-a", &alpha.id, "stay-a").await;
    add_session(&world.db, "prior-old", &archived.id, "stay-old").await;

    let mut saw_missing = false;
    let mut saw_archived = false;
    for (workspace_id, code, text) in [
        (
            "no-such-workspace",
            ErrorCode::SessionNotFound,
            "workspace not found",
        ),
        (
            archived.id.as_str(),
            ErrorCode::InvalidMessage,
            "workspace is archived",
        ),
    ] {
        let before_sessions = session_snap(&world.db).await;
        let before_workspaces = workspace_snap(&world.store).await;
        let mut current = Some(Arc::new(SessionManager::create(
            world.db.pool().clone().into(),
            &world.cwd,
            Some("prior-a"),
            None,
        )));
        let mut model = fresh_model(&world.model_config);
        let mut profile = fresh_profile();
        let replies = world
            .create_in(workspace_id, &mut current, &mut model, &mut profile)
            .await;
        let after_sessions = session_snap(&world.db).await;
        let after_workspaces = workspace_snap(&world.store).await;
        assert_eq!(before_sessions, after_sessions);
        assert_eq!(before_workspaces, after_workspaces);
        assert_eq!(current.as_ref().unwrap().get_session_id(), "prior-a");
        assert!(authenticated_ids(&replies).is_empty());
        let errors: Vec<_> = replies
            .iter()
            .filter_map(|message| match message {
                ServerMessage::SessionInWorkspaceCreationFailed { code, message } => {
                    Some((code.clone(), message.clone()))
                }
                _ => None,
            })
            .collect();
        assert_eq!(errors, vec![(code, text.to_string())]);
        if text == "workspace not found" {
            saw_missing = true;
        } else {
            saw_archived = true;
        }
    }
    assert!(saw_missing && saw_archived);
}

// Real-Git lifecycle contracts derived from specs/session-worktrees.md.
fn worktree_git(dir: &Path, args: &[&str]) -> String {
    let output = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().to_string()
}

fn worktree_repo(base: &Path) -> PathBuf {
    let repo = base.join("project with spaces");
    std::fs::create_dir_all(repo.join("src")).unwrap();
    worktree_git(&repo, &["init", "-b", "main"]);
    worktree_git(&repo, &["config", "user.email", "tests@example.test"]);
    worktree_git(&repo, &["config", "user.name", "RI tests"]);
    std::fs::write(repo.join("src/file.txt"), "original\n").unwrap();
    std::fs::write(repo.join(".gitignore"), "ignored.txt\n").unwrap();
    worktree_git(&repo, &["add", "."]);
    worktree_git(&repo, &["commit", "-m", "initial"]);
    repo.canonicalize().unwrap()
}

impl World {
    fn worktree_ctx(&self) -> super::session::DispatchCtx<'_> {
        super::session::DispatchCtx {
            runtime: &self.runtime,
            tx: &self.tx,
            tool_registry: &self.tool_registry,
            http_client: &self.http_client,
            model_config: &self.model_config,
            api_key: &self.api_key,
            sessions: &self.sessions,
            cwd: &self.cwd,
            db: &self.db,
            session_engines: &self.session_engines,
            subscribers: &self.subscribers,
            usage_store: &self.usage_store,
            cage_coordinator: &self.cage_coordinator,
        }
    }

    async fn worktree_action(&mut self, session_id: &str, archive: bool) -> Vec<ServerMessage> {
        use ri_sdk::protocol::workspace::WorkspaceActionPayload;
        let action = if archive {
            WorkspaceActionPayload::ArchiveSession {
                session_id: session_id.into(),
            }
        } else {
            WorkspaceActionPayload::UnarchiveSession {
                session_id: session_id.into(),
            }
        };
        super::workspaces::handle_workspace_action(&self.worktree_ctx(), action).await;
        let mut replies = Vec::new();
        while let Ok(reply) = self.rx.try_recv() {
            replies.push(reply);
        }
        replies
    }

    /// Archive `session_id` and wait for the reclamation that follows the reply.
    ///
    /// The reply carries the drawer update; deleting the checkout, the cage and
    /// the caches happens behind it. A test that looks at the filesystem has to
    /// wait for that second half, and for the notices it sends.
    async fn archive_and_settle(&mut self, session_id: &str) -> Vec<ServerMessage> {
        let mut replies = self.worktree_action(session_id, true).await;
        archive_settled(&self.db, &[session_id]).await;
        while let Ok(reply) = self.rx.try_recv() {
            replies.push(reply);
        }
        replies
    }

    async fn worktree_create(&mut self, root: &Path) -> Arc<SessionManager> {
        let ws = self
            .store
            .workspaces()
            .create_at_path(root.to_str().unwrap(), None)
            .await
            .unwrap();
        let mut current = None;
        let replies = self
            .create_in(
                &ws.id,
                &mut current,
                &mut fresh_model(&self.model_config.clone()),
                &mut fresh_profile(),
            )
            .await;
        assert!(
            !replies
                .iter()
                .any(|r| matches!(r, ServerMessage::Error { .. })),
            "{replies:?}"
        );
        current.expect("created session")
    }
}

#[tokio::test]
async fn worktree_lifecycle() {
    for partition in ["root", "subdirectory", "linked"] {
        let (mut world, dir) = World::open().await;
        let repo = worktree_repo(dir.path());
        let head = worktree_git(&repo, &["rev-parse", "HEAD"]);
        let registered = match partition {
            "subdirectory" => repo.join("src"),
            "linked" => {
                let linked = dir.path().join("linked");
                worktree_git(
                    &repo,
                    &["worktree", "add", "-b", "linked", linked.to_str().unwrap()],
                );
                linked.canonicalize().unwrap()
            }
            _ => repo.clone(),
        };
        // Dirty original is deliberately excluded from the new checkout.
        std::fs::write(repo.join("src/file.txt"), "original dirty\n").unwrap();
        let first = world.worktree_create(&registered).await;
        let second = world.worktree_create(&registered).await;
        let first_dir = direct_tool_working_dir(&world.db, Some(&first))
            .await
            .unwrap();
        let second_dir = direct_tool_working_dir(&world.db, Some(&second))
            .await
            .unwrap();
        assert_ne!(first_dir, registered, "new Git session must be isolated");
        assert_ne!(first_dir, second_dir);
        let checkout = if partition == "subdirectory" {
            first_dir.parent().unwrap()
        } else {
            &first_dir
        };
        assert_eq!(
            std::fs::read_to_string(checkout.join("src/file.txt")).unwrap(),
            "original\n"
        );
        assert_eq!(worktree_git(checkout, &["rev-parse", "HEAD"]), head);
        let branch = format!("ri/session-{}", first.get_session_id());
        assert_eq!(
            worktree_git(checkout, &["branch", "--show-current"]),
            branch
        );
        std::fs::write(checkout.join("committed.txt"), "session commit\n").unwrap();
        worktree_git(checkout, &["add", "committed.txt"]);
        worktree_git(checkout, &["commit", "-m", "session work"]);
        let committed = worktree_git(checkout, &["rev-parse", "HEAD"]);
        // The database, rather than an in-memory cwd, restores routing.
        let reopened = Database::open(&dir.path().join("session-in-workspace.db"))
            .await
            .unwrap();
        let loaded = Arc::new(SessionManager::create(
            reopened.pool().clone().into(),
            &world.cwd,
            Some(first.get_session_id()),
            None,
        ));
        assert_eq!(
            direct_tool_working_dir(&reopened, Some(&loaded))
                .await
                .unwrap(),
            first_dir
        );
        let messages = world
            .db
            .get_messages(first.get_session_id())
            .await
            .unwrap()
            .len();
        for _ in 0..2 {
            let replies = world.archive_and_settle(first.get_session_id()).await;
            assert!(
                !replies
                    .iter()
                    .any(|r| matches!(r, ServerMessage::Error { .. })),
                "{replies:?}"
            );
            assert_eq!(
                world.db.session_archived(first.get_session_id()).await,
                Some(true)
            );
            assert!(!checkout.exists());
            assert!(!worktree_git(&repo, &["worktree", "list", "--porcelain"])
                .contains(checkout.to_str().unwrap()));
        }
        assert_eq!(worktree_git(&repo, &["rev-parse", &branch]), committed);
        assert!(second_dir.exists());
        assert_eq!(
            std::fs::read_to_string(repo.join("src/file.txt")).unwrap(),
            "original dirty\n"
        );
        assert_eq!(
            world
                .db
                .get_messages(first.get_session_id())
                .await
                .unwrap()
                .len(),
            messages
        );
        let replies = world.worktree_action(first.get_session_id(), false).await;
        assert!(
            !replies
                .iter()
                .any(|r| matches!(r, ServerMessage::Error { .. })),
            "{replies:?}"
        );
        assert_eq!(
            world.db.session_archived(first.get_session_id()).await,
            Some(false)
        );
        assert_eq!(
            direct_tool_working_dir(&world.db, Some(&first))
                .await
                .unwrap(),
            first_dir
        );
        assert_eq!(worktree_git(checkout, &["rev-parse", "HEAD"]), committed);
        assert_eq!(
            std::fs::read_to_string(checkout.join("committed.txt")).unwrap(),
            "session commit\n"
        );
    }
}

#[tokio::test]
async fn worktree_dirty_retention() {
    for state in ["tracked", "staged", "untracked", "ignored", "locked"] {
        let (mut world, dir) = World::open().await;
        let repo = worktree_repo(dir.path());
        let session = world.worktree_create(&repo).await;
        let checkout = direct_tool_working_dir(&world.db, Some(&session))
            .await
            .unwrap();
        assert_ne!(checkout, repo, "new Git session must be isolated");
        let file = match state {
            "tracked" | "staged" => checkout.join("src/file.txt"),
            "ignored" => checkout.join("ignored.txt"),
            _ => checkout.join("untracked.txt"),
        };
        if state == "locked" {
            worktree_git(&repo, &["worktree", "lock", checkout.to_str().unwrap()]);
        } else {
            std::fs::write(&file, format!("retain {state}\n")).unwrap();
            if state == "staged" {
                worktree_git(&checkout, &["add", "."]);
            }
        }
        let before = worktree_git(&checkout, &["status", "--porcelain", "--ignored"]);
        let scratch = world
            .cage_coordinator
            .config()
            .await
            .scratch_dir
            .join(session.get_session_id());
        std::fs::create_dir_all(scratch.join("cargo-target")).unwrap();
        std::fs::write(scratch.join("cargo-target/cache"), "disposable").unwrap();
        let replies = world.archive_and_settle(session.get_session_id()).await;
        assert_eq!(
            world.db.session_archived(session.get_session_id()).await,
            Some(true)
        );
        assert!(
            !scratch.exists(),
            "retaining a worktree must not retain scratch"
        );
        assert!(checkout.exists());
        assert!(replies.iter().any(|r| matches!(r, ServerMessage::Notice { message } if message.contains("retained") && message.contains(checkout.to_str().unwrap()))), "retention notice: {replies:?}");
        assert!(
            !replies
                .iter()
                .any(|r| matches!(r, ServerMessage::Error { .. })),
            "an archive that succeeded must not report an error: {replies:?}"
        );
        let replies = world.worktree_action(session.get_session_id(), false).await;
        assert!(
            !replies
                .iter()
                .any(|r| matches!(r, ServerMessage::Error { .. })),
            "{replies:?}"
        );
        assert_eq!(
            world.db.session_archived(session.get_session_id()).await,
            Some(false)
        );
        assert_eq!(
            worktree_git(&checkout, &["status", "--porcelain", "--ignored"]),
            before
        );
        if state != "locked" {
            assert_eq!(
                std::fs::read_to_string(file).unwrap(),
                format!("retain {state}\n")
            );
        }
    }
}

/// R1 — a session forks the refreshed default branch. A registered checkout
/// that has not pulled still creates a current session, and stays untouched.
#[tokio::test]
async fn worktree_latest_default_branch() {
    let (mut world, dir) = World::open().await;
    let seed = worktree_repo(&dir.path().join("seed"));
    // Enough files that checking the session out takes longer than the fetch
    // from the local remote: the refresh then lands while the checkout runs,
    // which is the window this test is about.
    for index in 0..1200 {
        let parent = seed.join(format!("d{}", index % 20));
        std::fs::create_dir_all(&parent).unwrap();
        std::fs::write(parent.join(format!("f{index}.txt")), format!("{index}\n")).unwrap();
    }
    worktree_git(&seed, &["config", "user.email", "tests@example.test"]);
    worktree_git(&seed, &["config", "user.name", "RI tests"]);
    worktree_git(&seed, &["add", "."]);
    worktree_git(&seed, &["commit", "-m", "bulk"]);
    let origin = dir.path().join("origin.git");
    worktree_git(
        dir.path(),
        &[
            "clone",
            "--bare",
            seed.to_str().unwrap(),
            origin.to_str().unwrap(),
        ],
    );
    let registered = dir.path().join("registered");
    worktree_git(
        dir.path(),
        &[
            "clone",
            origin.to_str().unwrap(),
            registered.to_str().unwrap(),
        ],
    );
    let registered = registered.canonicalize().unwrap();

    // Advance origin/main from a second clone; the registered checkout stays
    // on the old commit, the way an un-pulled desktop checkout does.
    let author = dir.path().join("author");
    worktree_git(
        dir.path(),
        &["clone", origin.to_str().unwrap(), author.to_str().unwrap()],
    );
    worktree_git(&author, &["config", "user.email", "tests@example.test"]);
    worktree_git(&author, &["config", "user.name", "RI tests"]);
    std::fs::write(author.join("src/file.txt"), "latest main\n").unwrap();
    worktree_git(&author, &["add", "src/file.txt"]);
    worktree_git(&author, &["commit", "-m", "latest main"]);
    worktree_git(&author, &["push", "origin", "main"]);
    let latest = worktree_git(&author, &["rev-parse", "HEAD"]);
    let stale = worktree_git(&registered, &["rev-parse", "HEAD"]);
    assert_ne!(latest, stale);

    let session = world.worktree_create(&registered).await;
    let checkout = registered
        .join(".git")
        .join("ri-worktrees")
        .join(session.get_session_id());
    assert_eq!(
        worktree_git(&checkout, &["rev-parse", "HEAD"]),
        latest,
        "the session forks the refreshed default branch, not the stale local HEAD"
    );
    assert_eq!(
        std::fs::read_to_string(checkout.join("src/file.txt")).unwrap(),
        "latest main\n"
    );
    assert_eq!(
        worktree_git(&registered, &["rev-parse", "HEAD"]),
        stale,
        "refreshing the default branch never moves the registered checkout"
    );
    assert_eq!(
        std::fs::read_to_string(registered.join("src/file.txt")).unwrap(),
        "original\n"
    );
}

#[tokio::test]
async fn worktree_creation_errors() {
    let (mut world, dir) = World::open().await;
    let unborn = dir.path().join("unborn");
    std::fs::create_dir(&unborn).unwrap();
    worktree_git(&unborn, &["init", "-b", "main"]);
    let ws = world
        .store
        .workspaces()
        .create_at_path(unborn.to_str().unwrap(), None)
        .await
        .unwrap();
    let mut current = Some(Arc::new(SessionManager::create(
        world.db.pool().clone().into(),
        &world.cwd,
        Some("prior"),
        None,
    )));
    let before = world.db.get_session_ids().await.unwrap();
    let replies = world
        .create_in(
            &ws.id,
            &mut current,
            &mut fresh_model(&world.model_config.clone()),
            &mut fresh_profile(),
        )
        .await;
    assert!(
        replies
            .iter()
            .any(|r| matches!(r, ServerMessage::Error { .. })),
        "unborn repository must refuse creation"
    );
    assert_eq!(current.unwrap().get_session_id(), "prior");
    assert_eq!(world.db.get_session_ids().await.unwrap(), before);
    let plain = dir.path().join("plain");
    std::fs::create_dir(&plain).unwrap();
    let plain = plain.canonicalize().unwrap();
    let session = world.worktree_create(&plain).await;
    assert_eq!(
        direct_tool_working_dir(&world.db, Some(&session))
            .await
            .unwrap(),
        plain
    );
    let replies = world.worktree_action(session.get_session_id(), true).await;
    assert!(!replies
        .iter()
        .any(|r| matches!(r, ServerMessage::Error { .. })));
    assert!(plain.exists());
}

#[tokio::test]
async fn worktree_execution_guards() {
    for busy in ["engine", "direct-or-edit"] {
        let (mut world, dir) = World::open().await;
        let repo = worktree_repo(dir.path());
        let session = world.worktree_create(&repo).await;
        let checkout = direct_tool_working_dir(&world.db, Some(&session))
            .await
            .unwrap();
        let scratch = world
            .cage_coordinator
            .config()
            .await
            .scratch_dir
            .join(session.get_session_id());
        std::fs::create_dir_all(&scratch).unwrap();
        std::fs::write(scratch.join("cache"), "busy").unwrap();
        let lock = world
            .db
            .session_worktree_lock(session.get_session_id())
            .await;
        let guard = if busy == "direct-or-edit" {
            Some(lock.lock().await)
        } else {
            None
        };
        if busy == "engine" {
            let (prompt_tx, _) = mpsc::unbounded_channel();
            world.session_engines.write().await.insert(
                session.get_session_id().into(),
                SessionEngineHandle {
                    prompt_tx,
                    cancel_token: tokio_util::sync::CancellationToken::new(),
                    running: Arc::new(std::sync::atomic::AtomicBool::new(true)),
                },
            );
        }
        let replies = world.worktree_action(session.get_session_id(), true).await;
        assert!(
            replies.iter().any(
                |r| matches!(r, ServerMessage::Error { message, .. } if message.contains("running"))
            ),
            "{replies:?}"
        );
        assert_eq!(
            world.db.session_archived(session.get_session_id()).await,
            Some(false)
        );
        assert_eq!(
            std::fs::read_to_string(scratch.join("cache")).unwrap(),
            "busy"
        );
        assert!(checkout.exists());
        drop(guard);
        world.session_engines.write().await.clear();
        assert_ne!(checkout, repo);
        worktree_git(&repo, &["worktree", "remove", checkout.to_str().unwrap()]);
        assert!(
            direct_tool_working_dir(&world.db, Some(&session))
                .await
                .is_err(),
            "missing worktree must fail closed"
        );
        world.worktree_action(session.get_session_id(), true).await;
        assert!(
            direct_tool_working_dir(&world.db, Some(&session))
                .await
                .is_err(),
            "archived session must fail closed"
        );
    }
}

#[tokio::test]
async fn archive_reclaims_only_its_sessions_scratch() {
    for git in [false, true] {
        let (mut world, dir) = World::open().await;
        let root = if git {
            worktree_repo(dir.path())
        } else {
            dir.path().to_path_buf()
        };
        let session = world.worktree_create(&root).await;
        let scratch_root = world.cage_coordinator.config().await.scratch_dir;
        let scratch = scratch_root.join(session.get_session_id());
        let sibling = scratch_root.join("other-session");
        for path in [&scratch, &sibling] {
            std::fs::create_dir_all(path.join("cargo-target/debug")).unwrap();
            std::fs::write(path.join("cargo-target/debug/cache"), "keep sibling").unwrap();
        }
        for _ in 0..2 {
            let replies = world.archive_and_settle(session.get_session_id()).await;
            assert!(
                !replies
                    .iter()
                    .any(|r| matches!(r, ServerMessage::Error { .. })),
                "{replies:?}"
            );
            assert_eq!(
                world.db.session_archived(session.get_session_id()).await,
                Some(true)
            );
            assert!(!scratch.exists());
            assert_eq!(
                std::fs::read_to_string(sibling.join("cargo-target/debug/cache")).unwrap(),
                "keep sibling"
            );
        }
        let replies = world.worktree_action(session.get_session_id(), false).await;
        assert!(
            !replies
                .iter()
                .any(|r| matches!(r, ServerMessage::Error { .. })),
            "{replies:?}"
        );
        assert!(direct_tool_working_dir(&world.db, Some(&session))
            .await
            .unwrap()
            .exists());
        assert_eq!(
            world.db.session_archived(session.get_session_id()).await,
            Some(false)
        );
    }
}

#[tokio::test]
async fn archive_reports_scratch_cleanup_failure_without_undoing_archive() {
    let (mut world, dir) = World::open().await;
    let session = world.worktree_create(dir.path()).await;
    let scratch_root = world.cage_coordinator.config().await.scratch_dir;
    std::fs::create_dir_all(&scratch_root).unwrap();
    let scratch = scratch_root.join(session.get_session_id());
    // A file where the scratch directory should be forces a portable I/O
    // failure, even when the tests run as root.
    std::fs::write(&scratch, "unexpected file").unwrap();
    let replies = world.archive_and_settle(session.get_session_id()).await;
    assert_eq!(
        world.db.session_archived(session.get_session_id()).await,
        Some(true)
    );
    assert!(
        replies
            .iter()
            .any(|r| matches!(r, ServerMessage::Notice { message }
        if message.contains("Session archived; scratch cleanup failed"))),
        "{replies:?}"
    );
    assert!(
        !replies
            .iter()
            .any(|r| matches!(r, ServerMessage::Error { .. })),
        "the session is archived; the leftover scratch dir is a notice: {replies:?}"
    );
    assert!(
        replies
            .iter()
            .any(|r| matches!(r, ServerMessage::WorkspaceSessions { .. })),
        "{replies:?}"
    );
    assert_eq!(
        std::fs::read_to_string(&scratch).unwrap(),
        "unexpected file"
    );
    // Retrying archive can reclaim the scratch once the I/O problem is fixed.
    std::fs::remove_file(&scratch).unwrap();
    std::fs::create_dir(&scratch).unwrap();
    let replies = world.archive_and_settle(session.get_session_id()).await;
    assert!(
        !replies
            .iter()
            .any(|r| matches!(r, ServerMessage::Error { .. })),
        "{replies:?}"
    );
    assert!(!scratch.exists());
}

/// Wait until the archive's reclamation has finished for each session.
///
/// The reclaim task holds a session's worktree lock until its checkout and
/// scratch are gone, so a lock that can be taken again is the signal that the
/// disk work is done — no polling of individual paths, and no sleeping past the
/// work itself.
async fn archive_settled(db: &Database, session_ids: &[&str]) {
    for session_id in session_ids {
        let lock = db.session_worktree_lock(session_id).await;
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(20);
        while lock.try_lock().is_err() {
            assert!(
                tokio::time::Instant::now() < deadline,
                "archive reclamation for {session_id} never finished"
            );
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    }
}

/// Record the lineage `subagent_runs` row that makes `child` a delegated
/// session of `parent` — the only place the server looks for nesting.
async fn delegate(db: &Database, child: &str, parent: &str) {
    sqlx::query(
        "INSERT INTO subagent_runs \
         (session_id, parent_session_id, node_id, working_dir, status) \
         VALUES (?, ?, ?, '/tmp', 'completed')",
    )
    .bind(child)
    .bind(parent)
    .bind(child)
    .execute(db.pool())
    .await
    .unwrap();
}

/// A parent's delegated children belong to it: archiving the parent archives
/// the whole lineage in one action, so no child is left in the Active list
/// with no parent to open it from. Each child is reclaimed, not just flagged.
#[tokio::test]
async fn archiving_a_session_archives_its_delegated_children() {
    let (mut world, dir) = World::open().await;
    let workspace = world
        .store
        .workspaces()
        .create_at_path(dir.path().to_str().unwrap(), None)
        .await
        .unwrap();
    for id in ["parent", "child-a", "child-b", "grandchild", "solo"] {
        add_session(&world.db, id, &workspace.id, id).await;
    }
    delegate(&world.db, "child-a", "parent").await;
    delegate(&world.db, "child-b", "parent").await;
    delegate(&world.db, "grandchild", "child-a").await;

    let scratch_root = world.cage_coordinator.config().await.scratch_dir;
    let scratch: Vec<PathBuf> = ["parent", "child-a", "child-b", "grandchild", "solo"]
        .iter()
        .map(|id| scratch_root.join(id))
        .collect();
    for path in &scratch {
        std::fs::create_dir_all(path).unwrap();
        std::fs::write(path.join("cache"), "reclaim me").unwrap();
    }

    // Subscribe the test connection so the drawable session list, which the
    // archive broadcasts to every client, lands in the replies.
    world
        .subscribers
        .write()
        .await
        .insert("parent".into(), vec![world.tx.clone()]);

    let mut replies = world.worktree_action("parent", true).await;
    archive_settled(&world.db, &["parent", "child-a", "child-b", "grandchild"]).await;
    while let Ok(reply) = world.rx.try_recv() {
        replies.push(reply);
    }
    assert!(
        !replies
            .iter()
            .any(|r| matches!(r, ServerMessage::Error { .. })),
        "{replies:?}"
    );
    for id in ["parent", "child-a", "child-b", "grandchild"] {
        assert_eq!(
            world.db.session_archived(id).await,
            Some(true),
            "{id} belongs to the archived lineage"
        );
    }
    assert_eq!(
        world.db.session_archived("solo").await,
        Some(false),
        "a session outside the lineage is untouched"
    );
    for (path, id) in scratch
        .iter()
        .zip(["parent", "child-a", "child-b", "grandchild", "solo"])
    {
        if id == "solo" {
            assert!(path.exists(), "an unrelated session keeps its scratch");
        } else {
            assert!(!path.exists(), "{id}'s scratch is reclaimed");
        }
    }

    // Every drawer learns about the children at once, so none of them linger in
    // an Active view they were just removed from.
    let archived_flags = |messages: &[ServerMessage]| {
        let mut flags: BTreeMap<String, bool> = BTreeMap::new();
        for message in messages {
            if let ServerMessage::SessionsList { sessions } = message {
                for session in sessions {
                    flags.insert(session.session_id.clone(), session.is_archived);
                }
            }
        }
        flags
    };
    let flags = archived_flags(&replies);
    assert_eq!(flags.get("child-a"), Some(&true), "{flags:?}");
    assert_eq!(flags.get("grandchild"), Some(&true), "{flags:?}");
    assert_eq!(flags.get("solo"), Some(&false), "{flags:?}");
    assert!(
        replies.iter().any(
            |r| matches!(r, ServerMessage::WorkspaceSessions { workspace_id, .. }
                if workspace_id == &workspace.id)
        ),
        "{replies:?}"
    );
}

/// A child that is mid-run keeps running: the parent still archives, and the
/// requester is told which delegated session stayed active instead of being
/// handed an error that would suggest nothing happened.
#[tokio::test]
async fn a_running_child_stays_active_when_its_parent_is_archived() {
    let (mut world, dir) = World::open().await;
    let workspace = world
        .store
        .workspaces()
        .create_at_path(dir.path().to_str().unwrap(), None)
        .await
        .unwrap();
    for id in ["parent", "busy-child"] {
        add_session(&world.db, id, &workspace.id, id).await;
    }
    delegate(&world.db, "busy-child", "parent").await;
    let (prompt_tx, _) = mpsc::unbounded_channel();
    world.session_engines.write().await.insert(
        "busy-child".into(),
        SessionEngineHandle {
            prompt_tx,
            cancel_token: tokio_util::sync::CancellationToken::new(),
            running: Arc::new(std::sync::atomic::AtomicBool::new(true)),
        },
    );

    let replies = world.worktree_action("parent", true).await;
    assert_eq!(world.db.session_archived("parent").await, Some(true));
    assert_eq!(
        world.db.session_archived("busy-child").await,
        Some(false),
        "a running child is not archived mid-run"
    );
    assert!(
        !replies
            .iter()
            .any(|r| matches!(r, ServerMessage::Error { .. })),
        "the parent was archived; the child is a notice: {replies:?}"
    );
    assert!(
        replies
            .iter()
            .any(|r| matches!(r, ServerMessage::Notice { message }
            if message.contains("1 delegated session(s) stayed active"))),
        "{replies:?}"
    );
}

/// Selecting another session must not wait for the first session's archive
/// cleanup. The per-connection loop is serial, so archive work has to leave it.
///
/// A held write transaction makes the archive's final `set_session_archived`
/// wait (SQLite's busy timeout is 5s). Attaching to a second session still has
/// to be served while that write is pending.
#[tokio::test]
async fn archive_cleanup_does_not_block_attaching_another_session() {
    use ri_sdk::protocol::workspace::WorkspaceActionPayload;

    let (mut world, dir) = World::open().await;
    let workspace = world
        .store
        .workspaces()
        .create_at_path(dir.path().to_str().unwrap(), None)
        .await
        .unwrap();
    add_session(&world.db, "archive-me", &workspace.id, "old").await;
    add_session(&world.db, "switch-to", &workspace.id, "new").await;

    // Hold the single SQLite writer slot. The archive task will park in
    // `set_session_archived`; reads (including the attach) still proceed in WAL.
    let mut writer = world.db.pool().acquire().await.unwrap();
    sqlx::query("BEGIN IMMEDIATE")
        .execute(&mut *writer)
        .await
        .unwrap();

    let mut current = None;
    let mut model = fresh_model(&world.model_config.clone());
    let mut profile = fresh_profile();

    let archive_ctx = world.client_message_ctx();
    tokio::time::timeout(
        std::time::Duration::from_secs(2),
        super::handle_client_message(
            ClientMessage::WorkspaceAction {
                action: WorkspaceActionPayload::ArchiveSession {
                    session_id: "archive-me".into(),
                },
            },
            archive_ctx,
            &mut model,
            &mut profile,
            &mut current,
        ),
    )
    .await
    .expect("archive dispatch must return without waiting for cleanup");
    assert_eq!(
        world.db.session_archived("archive-me").await,
        Some(false),
        "the held writer must still be blocking the archive"
    );

    let attach_ctx = world.client_message_ctx();
    tokio::time::timeout(
        std::time::Duration::from_secs(2),
        super::handle_client_message(
            ClientMessage::AttachSession {
                session_id: Some("switch-to".into()),
            },
            attach_ctx,
            &mut model,
            &mut profile,
            &mut current,
        ),
    )
    .await
    .expect("attaching to another session must not wait for the archive");

    let attached = tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            if let ServerMessage::Authenticated { session_id, .. } =
                world.rx.recv().await.expect("server event channel")
            {
                break session_id;
            }
        }
    })
    .await
    .expect("attach reply must arrive while the archive is still blocked");
    assert_eq!(attached, "switch-to");

    sqlx::query("ROLLBACK").execute(&mut *writer).await.unwrap();
    drop(writer);

    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            if world.db.session_archived("archive-me").await == Some(true) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("archive must complete once the writer releases");
}

#[cfg(any(
    all(target_os = "macos", feature = "macos-sandbox"),
    all(target_os = "linux", feature = "linux-ebpf")
))]
#[cfg_attr(target_os = "linux", ignore = "requires a running ripd on the gateway")]
#[tokio::test]
async fn worktree_native_git_acceptance() {
    use crate::workspaces::session_worktrees::SessionWorktree;
    let (mut world, dir) = World::open().await;
    let repo = worktree_repo(dir.path());
    let first = world.worktree_create(&repo).await;
    let second = world.worktree_create(&repo).await;
    let checkout = direct_tool_working_dir(&world.db, Some(&first))
        .await
        .unwrap();
    let sibling = direct_tool_working_dir(&world.db, Some(&second))
        .await
        .unwrap();
    assert_ne!(checkout, repo);
    std::fs::write(repo.join("secret"), "original secret").unwrap();
    std::fs::write(sibling.join("secret"), "sibling secret").unwrap();
    let record = SessionWorktree {
        session_id: first.get_session_id().into(),
        repo_dir: repo.to_string_lossy().into(),
        common_dir: worktree_git(
            &checkout,
            &["rev-parse", "--path-format=absolute", "--git-common-dir"],
        ),
        checkout_dir: checkout.to_string_lossy().into(),
        git_dir: worktree_git(&checkout, &["rev-parse", "--absolute-git-dir"]),
        branch: worktree_git(&checkout, &["branch", "--show-current"]),
        subdir: "".into(),
    };
    let config = crate::cage::CageConfig {
        scratch_dir: dir.path().join("scratch"),
        net_mode: "deny".into(),
        connect_loopback: false,
        ..Default::default()
    };
    let command = format!("{}git status --porcelain && printf test > native.txt && git add native.txt && git -c user.name=Tests -c user.email=tests@example.test commit -m native",
        crate::extensions::bash::bash_env_prefix(first.get_session_id(), &config));
    let cage = crate::cage::CageCoordinator::new(config);
    if !cage.is_available() {
        eprintln!("skipping native git acceptance: cage backend unavailable");
        return;
    }
    cage.register_worktree(&record).await;
    let result = cage
        .run_caged(first.get_session_id(), &checkout, &command, 15)
        .await
        .unwrap();
    assert!(result.is_success(), "native Git must work: {result:?}");
    for path in [repo.join("secret"), sibling.join("secret")] {
        let quoted = format!("'{}'", path.to_str().unwrap().replace('\'', "'\"'\"'"));
        let result = cage
            .run_caged(
                first.get_session_id(),
                &checkout,
                &format!("cat {quoted}"),
                5,
            )
            .await
            .unwrap();
        assert!(!result.is_success(), "unrelated checkout must be denied");
        assert!(!result.output.contains("secret"));
    }
    cage.deprovision(first.get_session_id()).await;
}

/// A committed Git project cloned from a local bare origin, so the test needs
/// no network but still exercises the same remote-detection path a GitHub
/// project takes.
fn project_with_origin(parent: &Path) -> PathBuf {
    fn git(dir: &Path, args: &[&str]) {
        let status = std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .expect("run git");
        assert!(status.success(), "git {args:?} in {}", dir.display());
    }
    let seed = parent.join("seed");
    std::fs::create_dir_all(seed.join("src")).unwrap();
    git(&seed, &["init", "-b", "main"]);
    std::fs::write(seed.join("src/file.txt"), "committed\n").unwrap();
    git(&seed, &["add", "."]);
    git(
        &seed,
        &[
            "-c",
            "user.name=RI tests",
            "-c",
            "user.email=tests@example.test",
            "commit",
            "-m",
            "initial",
        ],
    );
    let origin = parent.join("origin.git");
    git(
        parent,
        &[
            "clone",
            "--bare",
            seed.to_str().unwrap(),
            origin.to_str().unwrap(),
        ],
    );
    let project = parent.join("project");
    git(
        parent,
        &["clone", origin.to_str().unwrap(), project.to_str().unwrap()],
    );
    project.canonicalize().unwrap()
}

/// Asking for the session list warms the projects it names, so the new session
/// the user clicks next forks without waiting on a network round trip. The warm
/// happens off the request path, so the test waits for it to land in the cache.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn getsessions_warms_the_registered_projects() {
    let (world, dir) = World::open().await;
    let project = project_with_origin(dir.path());
    let origin_main = {
        let output = std::process::Command::new("git")
            .arg("-C")
            .arg(&project)
            .args(["rev-parse", "origin/main"])
            .output()
            .unwrap();
        String::from_utf8(output.stdout).unwrap().trim().to_string()
    };
    world
        .store
        .workspaces()
        .create_at_path(project.to_str().unwrap(), Some("Project"))
        .await
        .unwrap();
    let common = std::fs::canonicalize(project.join(".git")).unwrap();
    let tracking = "refs/remotes/origin/main";
    assert!(
        crate::workspaces::session_worktrees::cached_refresh(&common, tracking)
            .await
            .is_none(),
        "the cache starts cold"
    );

    let ctx = world.ctx();
    let mut current = None;
    let mut model = fresh_model(&world.model_config);
    let profile = fresh_profile();
    super::session::handle_getsessions(&ctx, &mut current, &mut model, &profile).await;

    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(15);
    loop {
        if let Some(commit) =
            crate::workspaces::session_worktrees::cached_refresh(&common, tracking).await
        {
            assert_eq!(commit, origin_main, "the warm resolved the default branch");
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the session list never warmed the project"
        );
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    drop(dir);
}

// ── Archive latency ───────────────────────────────────────────────────────
//
// Archiving is a click in the drawer: the row leaves the Active list when the
// `SessionsList` broadcast lands, so every millisecond the archive path spends
// is a millisecond the user watches a row that should already be gone. These
// tests measure where that time goes (`archive_phase_costs`, run with
// `--nocapture`) and pin the latency the click actually experiences
// (`archiving_reaches_the_drawer_immediately`).

/// A checkout the size a long session leaves behind: the tracked tree plus the
/// build output tools wrote into it, which Git sees only as one ignored
/// directory.
const ARCHIVE_TRACKED_FILES: usize = 600;
const ARCHIVE_CHECKOUT_CACHE_FILES: usize = 3_000;
/// Tool caches in the session scratch, reclaimed after the session stops.
const ARCHIVE_SCRATCH_FILES: usize = 3_000;
/// Messages in a neighbouring session: the session list counts them on every
/// broadcast, so the size of the transcript database is part of the click.
const ARCHIVE_HISTORY_MESSAGES: i64 = 4_000;

fn write_many_files(dir: &Path, count: usize, prefix: &str) {
    std::fs::create_dir_all(dir).unwrap();
    let body = "x".repeat(512);
    for index in 0..count {
        std::fs::write(dir.join(format!("{prefix}-{index:05}.bin")), &body).unwrap();
    }
}

/// A Git project as a session finds it: a committed tree plus the `.gitignore`
/// that keeps build output out of Git's index.
fn archive_project(base: &Path) -> PathBuf {
    let repo = base.join("archive project");
    std::fs::create_dir_all(repo.join("src")).unwrap();
    worktree_git(&repo, &["init", "-b", "main"]);
    worktree_git(&repo, &["config", "user.email", "tests@example.test"]);
    worktree_git(&repo, &["config", "user.name", "RI tests"]);
    std::fs::write(repo.join(".gitignore"), "target/\n").unwrap();
    for index in 0..ARCHIVE_TRACKED_FILES {
        std::fs::write(
            repo.join("src").join(format!("file-{index:04}.txt")),
            "tracked\n",
        )
        .unwrap();
    }
    worktree_git(&repo, &["add", "."]);
    worktree_git(&repo, &["commit", "-m", "initial"]);
    repo.canonicalize().unwrap()
}

/// Fill a neighbouring session with history in one statement, so the session
/// list's count query sees a database the size of a real one.
async fn seed_history(db: &Database, session_id: &str, count: i64) {
    db.ensure_session_in_workspace(session_id, "general")
        .await
        .unwrap();
    sqlx::query(
        "WITH RECURSIVE seq(value) AS (SELECT 0 UNION ALL SELECT value + 1 FROM seq WHERE value < ?)
         INSERT INTO messages (session_id, entry_id, parent_id, entry_type, role, content, entry_index)
         SELECT ?, 'history-' || value, ?, 'message', 'user', 'history', value FROM seq",
    )
    .bind(count)
    .bind(session_id)
    .bind(session_id)
    .execute(db.pool())
    .await
    .unwrap();
}

/// Wait for work the archive finishes after its reply. The contract is "soon",
/// not "before the reply": a reclamation that fails leaves the session archived
/// and reports a notice, so waiting here is the test's job, not the user's.
async fn eventually(what: &str, timeout: std::time::Duration, mut check: impl FnMut() -> bool) {
    let deadline = tokio::time::Instant::now() + timeout;
    while !check() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for {what}"
        );
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
}

/// Where the archive's milliseconds go, phase by phase, on a session shaped like
/// the ones users archive. Prints a table (run with `--nocapture`) and fails
/// only if a phase that must succeed did not.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn archive_phase_costs() {
    let (mut world, dir) = World::open().await;
    let project = archive_project(dir.path());
    let session = world.worktree_create(&project).await;
    let id = session.get_session_id().to_string();
    let checkout = direct_tool_working_dir(&world.db, Some(&session))
        .await
        .unwrap();
    // The session compiled something and filled its scratch, which is what makes
    // reclamation expensive.
    write_many_files(
        &checkout.join("target"),
        ARCHIVE_CHECKOUT_CACHE_FILES,
        "obj",
    );
    let scratch = world.cage_coordinator.config().await.scratch_dir;
    write_many_files(&scratch.join(&id), ARCHIVE_SCRATCH_FILES, "cache");
    seed_history(&world.db, "history", ARCHIVE_HISTORY_MESSAGES).await;

    let mut phases: Vec<(&str, std::time::Duration)> = Vec::new();

    let started = std::time::Instant::now();
    let worktree = crate::workspaces::session_worktrees::get(&world.db, &id)
        .await
        .unwrap();
    phases.push(("load worktree row", started.elapsed()));

    // A session that compiled something: Git sees ignored output, so the
    // checkout is retained (the agent's uncommitted data is not ours to throw
    // away). The check still walks the tree.
    let started = std::time::Instant::now();
    let retained_dirty = worktree.as_ref().unwrap().archive().await.unwrap();
    phases.push(("checkout check (dirty)", started.elapsed()));

    // The same checkout with that output gone: this is the delete.
    std::fs::remove_dir_all(checkout.join("target")).unwrap();
    let started = std::time::Instant::now();
    let retained_clean = worktree.as_ref().unwrap().archive().await.unwrap();
    phases.push(("reclaim checkout (git)", started.elapsed()));

    let started = std::time::Instant::now();
    world.db.set_session_archived(&id, true).await.unwrap();
    phases.push(("flip archived flag", started.elapsed()));

    let started = std::time::Instant::now();
    world.cage_coordinator.deprovision(&id).await;
    phases.push(("cage deprovision", started.elapsed()));

    let started = std::time::Instant::now();
    let cleaned = world.cage_coordinator.cleanup_scratch(&id).await;
    phases.push(("reclaim scratch (rm -r)", started.elapsed()));

    let started = std::time::Instant::now();
    let list = super::session::build_sessions_list(&world.db, &world.session_engines).await;
    phases.push(("build SessionsList", started.elapsed()));

    let total: std::time::Duration = phases.iter().map(|(_, cost)| *cost).sum();
    let millis = |cost: &std::time::Duration| cost.as_secs_f64() * 1000.0;
    println!(
        "\narchive phases — {ARCHIVE_TRACKED_FILES} tracked files, \
         {ARCHIVE_CHECKOUT_CACHE_FILES} ignored checkout files, \
         {ARCHIVE_SCRATCH_FILES} scratch files, \
         {ARCHIVE_HISTORY_MESSAGES} history messages"
    );
    for (phase, cost) in &phases {
        println!("  {phase:<26} {:>9.2} ms", millis(cost));
    }
    println!("  {:<26} {:>9.2} ms", "total", millis(&total));

    assert_eq!(
        retained_dirty.as_deref(),
        Some("uncommitted or ignored files"),
        "build output is not deleted behind the user's back"
    );
    assert_eq!(retained_clean, None, "a clean checkout is reclaimed");
    assert!(cleaned.is_ok(), "scratch is reclaimed: {cleaned:?}");
    assert!(matches!(list, ServerMessage::SessionsList { .. }));
}

/// The click, end to end: send the archive and time how long until a subscribed
/// client is told the session is archived. That broadcast is what makes the row
/// leave the drawer, so it is the latency the user feels.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn archiving_reaches_the_drawer_immediately() {
    use ri_sdk::protocol::workspace::WorkspaceActionPayload;

    let (mut world, dir) = World::open().await;
    let project = archive_project(dir.path());
    let session = world.worktree_create(&project).await;
    let id = session.get_session_id().to_string();
    // A clean checkout is reclaimed (a dirty one is retained, which is the
    // slower path: nothing to delete, but a Git walk first), and the scratch
    // holds the tool caches a long session accumulates.
    let checkout = direct_tool_working_dir(&world.db, Some(&session))
        .await
        .unwrap();
    let scratch = world.cage_coordinator.config().await.scratch_dir.join(&id);
    write_many_files(&scratch, ARCHIVE_SCRATCH_FILES, "cache");
    seed_history(&world.db, "history", ARCHIVE_HISTORY_MESSAGES).await;

    // Subscribe the connection the way a drawer does, so the broadcast reaches
    // this test the way it reaches a client.
    world
        .subscribers
        .write()
        .await
        .insert(id.clone(), vec![world.tx.clone()]);

    // Hold the replies directly: the dispatch context borrows the sender.
    let mut replies = std::mem::replace(&mut world.rx, mpsc::unbounded_channel().1);
    let ctx = world.client_message_ctx();
    let mut current = None;
    let mut model = fresh_model(&world.model_config.clone());
    let mut profile = fresh_profile();
    let started = std::time::Instant::now();
    super::handle_client_message(
        ClientMessage::WorkspaceAction {
            action: WorkspaceActionPayload::ArchiveSession {
                session_id: id.clone(),
            },
        },
        ctx,
        &mut model,
        &mut profile,
        &mut current,
    )
    .await;

    // The first list that reports this session archived is the one the drawer
    // reacts to.
    let latency = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            let message = replies.recv().await.expect("the connection stays open");
            if let ServerMessage::SessionsList { sessions } = message {
                if sessions
                    .iter()
                    .any(|session| session.session_id == id && session.is_archived)
                {
                    return started.elapsed();
                }
            }
        }
    })
    .await
    .expect("the drawer must hear that the session was archived");

    println!(
        "\narchive reached the drawer in {:.2} ms",
        latency.as_secs_f64() * 1000.0
    );
    assert_eq!(world.db.session_archived(&id).await, Some(true));
    eventually(
        "the checkout to be reclaimed",
        std::time::Duration::from_secs(10),
        || !checkout.exists(),
    )
    .await;
    eventually(
        "the scratch to be reclaimed",
        std::time::Duration::from_secs(10),
        || !scratch.exists(),
    )
    .await;
}
