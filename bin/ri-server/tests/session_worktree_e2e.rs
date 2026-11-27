//! End-to-end contract for session worktrees (specs/session-worktrees.md).
//!
//! Unlike the handler-level contracts in `ri_server::server::dispatch::session_in_workspace`,
//! this test boots the shipped `ri-server` binary against an empty temporary
//! database, connects over a real WebSocket with the SDK client, and observes a
//! real Git repository on disk. Native Git is the oracle: every assertion about
//! a checkout is checked with `git` itself, not with the server's own view.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use ri_sdk::client::{rpc::Config as RpcConfig, AppChannel};
use ri_sdk::config::ServerConfig;
use ri_sdk::protocol::{ClientMessage, ServerMessage};
use ri_server::server::db::config::ConfigRepository;
use ri_server::server::db::Database;
use ri_sdk::protocol::workspace::{WorkspaceActionPayload, WorkspaceData, WorkspaceSession};

const TOKEN: &str = "session-worktree-e2e";

// ── Native Git as the oracle ──────────────────────────────────────────────

fn require_loopback(test: &str) -> bool {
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

fn git(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .expect("run git");
    assert!(
        output.status.success(),
        "git {args:?} in {}: {}",
        dir.display(),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().to_string()
}

/// A committed Git project registered as a workspace. The path contains a
/// space on purpose: worktree provisioning must not depend on shell quoting.
fn repo_fixture(base: &Path) -> PathBuf {
    let repo = base.join("project with spaces");
    std::fs::create_dir_all(repo.join("src")).unwrap();
    git(&repo, &["init", "-b", "main"]);
    git(&repo, &["config", "user.email", "e2e@example.test"]);
    git(&repo, &["config", "user.name", "RI e2e"]);
    std::fs::write(repo.join("src/file.txt"), "committed\n").unwrap();
    std::fs::write(repo.join(".gitignore"), "ignored.txt\n").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-m", "initial"]);
    repo.canonicalize().unwrap()
}

// ── The real server process ──────────────────────────────────────────────

struct RiServer {
    child: Child,
    port: u16,
    log_path: PathBuf,
}

impl RiServer {
    async fn start(tmp: &Path) -> Self {
        let db_path = tmp.join("ri-e2e.db");
        let port = {
            let probe = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            probe.local_addr().unwrap().port()
        };
        // Seed the bind address and auth token before the server boots: the
        // defaults would collide with a locally running ri-server.
        {
            let db = Database::open(&db_path).await.expect("open e2e database");
            db.save_config(&ServerConfig {
                bind_addr: format!("127.0.0.1:{port}"),
                auth_token: Some(TOKEN.to_string()),
                ..Default::default()
            })
            .await
            .expect("seed server config");
        }
        let log_path = tmp.join("ri-server.log");
        let log = std::fs::File::create(&log_path).unwrap();
        let child = Command::new(env!("CARGO_BIN_EXE_ri-server"))
            .arg("--config")
            .arg(&db_path)
            .env("RUST_LOG", "info")
            .stdout(Stdio::null())
            .stderr(Stdio::from(log))
            .spawn()
            .expect("spawn ri-server");
        let server = Self {
            child,
            port,
            log_path,
        };
        server.wait_until_listening().await;
        server
    }

    fn url(&self) -> String {
        format!("ws://127.0.0.1:{}/v2/rpc?token={TOKEN}", self.port)
    }

    async fn wait_until_listening(&self) {
        let deadline = Instant::now() + Duration::from_secs(30);
        while Instant::now() < deadline {
            if std::net::TcpStream::connect(("127.0.0.1", self.port)).is_ok() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!(
            "ri-server never listened on port {} within 30s:\n{}",
            self.port,
            self.log_tail()
        );
    }

    fn log_tail(&self) -> String {
        let text = std::fs::read_to_string(&self.log_path).unwrap_or_default();
        let lines: Vec<&str> = text.lines().collect();
        lines[lines.len().saturating_sub(20)..].join("\n")
    }
}

impl Drop for RiServer {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

// ── Protocol helpers ─────────────────────────────────────────────────────

fn summarise(message: &ServerMessage) -> String {
    format!("{message:?}").chars().take(160).collect()
}

fn drain(client: &mut AppChannel) {
    while client.try_recv().is_ok() {}
}

async fn await_matching(
    client: &mut AppChannel,
    what: &str,
    mut matches: impl FnMut(&ServerMessage) -> bool,
) -> ServerMessage {
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut seen: Vec<String> = Vec::new();
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let next = tokio::time::timeout(left, client.recv())
            .await
            .unwrap_or_else(|_| panic!("timed out waiting for {what}; saw {seen:?}"));
        let Some(message) = next else {
            panic!("server closed the connection while waiting for {what}; saw {seen:?}");
        };
        if matches(&message) {
            return message;
        }
        seen.push(summarise(&message));
    }
}

async fn register_workspace(client: &mut AppChannel, path: &Path, name: &str) -> WorkspaceData {
    drain(client);
    client
        .send(ClientMessage::WorkspaceAction {
            action: WorkspaceActionPayload::RegisterWorkspace {
                path: path.to_string_lossy().into_owned(),
                name: Some(name.to_string()),
            },
        })
        .await
        .unwrap();
    match await_matching(client, "workspace snapshot", |message| {
        matches!(message, ServerMessage::WorkspaceSnapshot { .. })
    })
    .await
    {
        ServerMessage::WorkspaceSnapshot { workspace } => workspace,
        other => unreachable!("{}", summarise(&other)),
    }
}

async fn new_session(client: &mut AppChannel, workspace_id: &str) -> String {
    drain(client);
    client
        .send(ClientMessage::NewSessionInWorkspace {
            workspace_id: workspace_id.to_string(),
        })
        .await
        .unwrap();
    match await_matching(client, "session authentication", |message| {
        matches!(message, ServerMessage::Authenticated { .. })
    })
    .await
    {
        ServerMessage::Authenticated { session_id, .. } => session_id,
        other => unreachable!("{}", summarise(&other)),
    }
}

/// Archive or unarchive a session. `Some(reason)` is the retention notice the
/// server pushes (as a toast, not as a chat error) when it deliberately kept
/// the checkout.
async fn set_archived(client: &mut AppChannel, session_id: &str, archived: bool) -> Option<String> {
    drain(client);
    let action = if archived {
        WorkspaceActionPayload::ArchiveSession {
            session_id: session_id.to_string(),
        }
    } else {
        WorkspaceActionPayload::UnarchiveSession {
            session_id: session_id.to_string(),
        }
    };
    client
        .send(ClientMessage::WorkspaceAction { action })
        .await
        .unwrap();
    // The notice is pushed before the list reply, so collect it on the way.
    let mut notice = None;
    loop {
        match await_matching(client, "archive reply", |_| true).await {
            ServerMessage::Notice { message } => notice = Some(message),
            ServerMessage::WorkspaceSessions { .. } => return notice,
            ServerMessage::Error { message, .. } => {
                panic!("archive action failed: {message}")
            }
            _ => {}
        }
    }
}

async fn list_sessions(client: &mut AppChannel, workspace_id: &str) -> Vec<WorkspaceSession> {
    drain(client);
    client
        .send(ClientMessage::WorkspaceAction {
            action: WorkspaceActionPayload::ListWorkspaceSessions {
                workspace_id: workspace_id.to_string(),
            },
        })
        .await
        .unwrap();
    match await_matching(client, "workspace sessions", |message| {
        matches!(message, ServerMessage::WorkspaceSessions { .. })
    })
    .await
    {
        ServerMessage::WorkspaceSessions { sessions, .. } => sessions,
        other => unreachable!("{}", summarise(&other)),
    }
}

async fn archived_flag(client: &mut AppChannel, workspace_id: &str, session_id: &str) -> bool {
    list_sessions(client, workspace_id)
        .await
        .into_iter()
        .find(|session| session.session_id == session_id)
        .expect("session is listed in its workspace")
        .is_archived
}

/// A direct tool call resolves the session's execution directory before it
/// looks the tool up, so the reply reports which directory the server would
/// run in — including its refusals.
async fn run_tool_reply(client: &mut AppChannel) -> String {
    drain(client);
    client
        .send(ClientMessage::RunTool {
            name: "bash".to_string(),
            arguments: "{}".to_string(),
        })
        .await
        .unwrap();
    match await_matching(client, "tool reply", |message| {
        matches!(
            message,
            ServerMessage::Error { .. } | ServerMessage::ToolResult { .. }
        )
    })
    .await
    {
        ServerMessage::Error { message, .. } => message,
        other => summarise(&other),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn session_worktree_lifecycle_end_to_end() {
    if !require_loopback("session_worktree_lifecycle_end_to_end") {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let repo = repo_fixture(tmp.path());
    // Uncommitted work in the original checkout must not reach the session.
    std::fs::write(repo.join("src/file.txt"), "dirty in the original\n").unwrap();
    let original_head = git(&repo, &["rev-parse", "HEAD"]);

    let server = RiServer::start(tmp.path()).await;
    let mut client = AppChannel::connect(RpcConfig::new(server.url()))
        .await
        .expect("connect to ri-server");

    // R1 — a registered Git checkout is a workspace.
    let workspace = register_workspace(&mut client, &repo, "e2e project").await;
    assert_eq!(PathBuf::from(&workspace.root_dir), repo);
    assert!(
        list_sessions(&mut client, &workspace.id).await.is_empty(),
        "a fresh workspace has no sessions"
    );

    // R1 — a new session runs in its own worktree at the registered HEAD.
    let session_id = new_session(&mut client, &workspace.id).await;
    let branch = format!("ri/session-{session_id}");
    let checkout = repo.join(".git").join("ri-worktrees").join(&session_id);
    assert!(
        checkout.is_dir(),
        "new session must provision a managed checkout at {}",
        checkout.display()
    );
    assert_eq!(git(&checkout, &["branch", "--show-current"]), branch);
    assert_eq!(git(&checkout, &["rev-parse", "HEAD"]), original_head);
    assert_eq!(
        std::fs::read_to_string(checkout.join("src/file.txt")).unwrap(),
        "committed\n",
        "the session checkout starts from HEAD, not from the dirty original"
    );
    assert_eq!(
        git(&repo, &["rev-parse", "HEAD"]),
        original_head,
        "the original checkout keeps its HEAD"
    );
    assert_eq!(
        std::fs::read_to_string(repo.join("src/file.txt")).unwrap(),
        "dirty in the original\n",
        "the original checkout keeps its uncommitted work"
    );

    // R2 — execution resolves through the persisted checkout (the refusal here
    // is the missing cage tool, not a missing or archived directory).
    let live = run_tool_reply(&mut client).await;
    assert!(
        !live.contains("worktree is missing") && !live.contains("archived"),
        "a live session must resolve its managed checkout: {live}"
    );

    // Session work lands on the session branch.
    std::fs::write(checkout.join("session.txt"), "session commit\n").unwrap();
    git(&checkout, &["add", "session.txt"]);
    git(&checkout, &["commit", "-m", "session work"]);
    let session_commit = git(&checkout, &["rev-parse", "HEAD"]);
    assert_ne!(session_commit, original_head);

    // R3 — archiving a clean session removes the checkout, keeps the branch.
    assert_eq!(set_archived(&mut client, &session_id, true).await, None);
    assert!(!checkout.exists(), "a clean checkout is removed on archive");
    assert_eq!(
        git(&repo, &["rev-parse", &branch]),
        session_commit,
        "the branch and its commits survive the archive"
    );
    assert!(
        !git(&repo, &["worktree", "list", "--porcelain"]).contains(checkout.to_str().unwrap()),
        "the removed checkout is no longer a registered worktree"
    );
    assert!(archived_flag(&mut client, &workspace.id, &session_id).await);
    // Repeated archive is safe.
    assert_eq!(set_archived(&mut client, &session_id, true).await, None);
    assert!(archived_flag(&mut client, &workspace.id, &session_id).await);

    // R7 — a new execution after archive fails closed.
    let after_archive = run_tool_reply(&mut client).await;
    assert!(
        after_archive.contains("archived"),
        "an archived session must refuse execution: {after_archive}"
    );

    // R5 — unarchive recreates the checkout from the retained branch.
    assert_eq!(set_archived(&mut client, &session_id, false).await, None);
    assert!(
        checkout.is_dir(),
        "unarchive recreates the managed checkout"
    );
    assert_eq!(git(&checkout, &["branch", "--show-current"]), branch);
    assert_eq!(
        git(&checkout, &["rev-parse", "HEAD"]),
        session_commit,
        "the recreated checkout carries the session commit"
    );
    assert_eq!(
        std::fs::read_to_string(checkout.join("session.txt")).unwrap(),
        "session commit\n"
    );
    assert!(!archived_flag(&mut client, &workspace.id, &session_id).await);

    // R4 — a dirty checkout is retained, with a visible notice.
    std::fs::write(checkout.join("untracked.txt"), "keep me\n").unwrap();
    let notice = set_archived(&mut client, &session_id, true)
        .await
        .expect("a dirty checkout is retained with a notice");
    assert!(
        notice.contains("retained") && notice.contains(checkout.to_str().unwrap()),
        "retention notice names the kept checkout: {notice}"
    );
    assert!(checkout.is_dir(), "a dirty checkout survives the archive");
    assert!(archived_flag(&mut client, &workspace.id, &session_id).await);

    // R5 — unarchive reuses the retained checkout unchanged.
    assert_eq!(set_archived(&mut client, &session_id, false).await, None);
    assert_eq!(
        std::fs::read_to_string(checkout.join("untracked.txt")).unwrap(),
        "keep me\n"
    );
    assert_eq!(git(&checkout, &["rev-parse", "HEAD"]), session_commit);

    // R1/R3 — the original checkout never moved through any of this.
    assert_eq!(git(&repo, &["rev-parse", "HEAD"]), original_head);
    assert_eq!(
        std::fs::read_to_string(repo.join("src/file.txt")).unwrap(),
        "dirty in the original\n"
    );
}

/// R1 — sessions fork the latest commit of the repository's default branch.
/// A registered checkout that has not pulled still gets a current session,
/// and the checkout itself is never moved or dirtied.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn session_worktree_forks_latest_default_branch() {
    let tmp = tempfile::tempdir().unwrap();
    let seed = repo_fixture(&tmp.path().join("seed"));
    let origin = tmp.path().join("origin.git");
    git(
        tmp.path(),
        &[
            "clone",
            "--bare",
            seed.to_str().unwrap(),
            origin.to_str().unwrap(),
        ],
    );
    let registered = tmp.path().join("registered");
    git(
        tmp.path(),
        &[
            "clone",
            origin.to_str().unwrap(),
            registered.to_str().unwrap(),
        ],
    );
    let registered = registered.canonicalize().unwrap();

    // Advance origin/main from a second clone. The registered checkout stays
    // on the old commit, the way an un-pulled desktop checkout does.
    let author = tmp.path().join("author");
    git(
        tmp.path(),
        &["clone", origin.to_str().unwrap(), author.to_str().unwrap()],
    );
    git(&author, &["config", "user.email", "e2e@example.test"]);
    git(&author, &["config", "user.name", "RI e2e"]);
    std::fs::write(author.join("src/file.txt"), "latest main\n").unwrap();
    git(&author, &["add", "src/file.txt"]);
    git(&author, &["commit", "-m", "latest main"]);
    git(&author, &["push", "origin", "main"]);
    let latest = git(&author, &["rev-parse", "HEAD"]);
    let stale = git(&registered, &["rev-parse", "HEAD"]);
    assert_ne!(latest, stale);
    assert_eq!(git(&registered, &["rev-parse", "origin/main"]), stale);

    let server = RiServer::start(tmp.path()).await;
    let mut client = AppChannel::connect(RpcConfig::new(server.url()))
        .await
        .expect("connect to ri-server");
    let workspace = register_workspace(&mut client, &registered, "remote project").await;

    for attempt in 0..2 {
        let session_id = new_session(&mut client, &workspace.id).await;
        let checkout = registered
            .join(".git")
            .join("ri-worktrees")
            .join(&session_id);
        assert_eq!(
            git(&checkout, &["rev-parse", "HEAD"]),
            latest,
            "session {attempt} must fork the refreshed default branch, not the stale local HEAD"
        );
        assert_eq!(
            std::fs::read_to_string(checkout.join("src/file.txt")).unwrap(),
            "latest main\n"
        );
    }

    assert_eq!(
        git(&registered, &["rev-parse", "HEAD"]),
        stale,
        "refreshing the default branch never moves the registered checkout"
    );
    assert_eq!(
        std::fs::read_to_string(registered.join("src/file.txt")).unwrap(),
        "committed\n"
    );
    assert_eq!(
        git(&registered, &["rev-parse", "origin/main"]),
        latest,
        "the refresh updates only the remote-tracking branch"
    );
}

/// R6 — a repository without an initial commit cannot host a session, and the
/// refusal leaves the workspace and the current session untouched.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unborn_repository_refuses_session_creation() {
    if !require_loopback("unborn_repository_refuses_session_creation") {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let repo = repo_fixture(tmp.path());
    let unborn = tmp.path().join("unborn");
    std::fs::create_dir_all(&unborn).unwrap();
    git(&unborn, &["init", "-b", "main"]);
    let unborn = unborn.canonicalize().unwrap();

    let server = RiServer::start(tmp.path()).await;
    let mut client = AppChannel::connect(RpcConfig::new(server.url()))
        .await
        .expect("connect to ri-server");

    let live = register_workspace(&mut client, &repo, "live").await;
    let session_id = new_session(&mut client, &live.id).await;
    let checkout = repo.join(".git").join("ri-worktrees").join(&session_id);
    assert!(checkout.is_dir());

    let unborn_workspace = register_workspace(&mut client, &unborn, "unborn").await;
    drain(&mut client);
    client
        .send(ClientMessage::NewSessionInWorkspace {
            workspace_id: unborn_workspace.id.clone(),
        })
        .await
        .unwrap();
    let refusal = match await_matching(&mut client, "creation refusal", |message| {
        matches!(
            message,
            ServerMessage::Error { .. } | ServerMessage::Authenticated { .. }
        )
    })
    .await
    {
        ServerMessage::Error { message, .. } => message,
        other => panic!(
            "an unborn repository must refuse a session: {}",
            summarise(&other)
        ),
    };
    assert!(
        refusal.contains("initial commit"),
        "the refusal explains the missing commit: {refusal}"
    );
    assert!(
        list_sessions(&mut client, &unborn_workspace.id)
            .await
            .is_empty(),
        "no session is published for the refused project"
    );
    // The refusal did not disturb the healthy session or its checkout.
    assert!(checkout.is_dir());
    assert_eq!(list_sessions(&mut client, &live.id).await.len(), 1);
}
