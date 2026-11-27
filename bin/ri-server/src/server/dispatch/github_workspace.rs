//! Server contract for cloning a GitHub project, working in it, and pushing.
//! GitHub is a local HTTP stand-in. It records requests and never leaves the machine.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use ri_sdk::config::ModelConfig;
use ri_sdk::protocol::{ErrorCode, ServerMessage, WorkspaceActionPayload};
use ri_sdk::registry::ToolRegistry;
use ri_session::SessionManager;
use tempfile::TempDir;
use tokio::sync::{mpsc, RwLock};

use super::session::direct_tool_working_dir;
use super::workspaces::handle_workspace_action;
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
    session_engines: Arc<RwLock<std::collections::HashMap<String, SessionEngineHandle>>>,
    subscribers:
        Arc<RwLock<std::collections::HashMap<String, Vec<mpsc::UnboundedSender<ServerMessage>>>>>,
    usage_store: crate::usage_tracking::UsageStore,
    cage_coordinator: Arc<crate::cage::CageCoordinator>,
    tx: mpsc::UnboundedSender<ServerMessage>,
    rx: mpsc::UnboundedReceiver<ServerMessage>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Row {
    name: String,
    description: String,
    root_dir: String,
    archived: bool,
}

impl World {
    async fn open(root: &Path) -> Self {
        let db = Arc::new(Database::open(&root.join("github.db")).await.expect("db"));
        let store = WorkspaceStore::new(db.pool().clone(), root.join("workspace-files"));
        let (tx, rx) = mpsc::unbounded_channel();
        let usage_store = crate::usage_tracking::UsageStore::new(db.pool().clone()).await;
        Self {
            runtime: Default::default(),
            cwd: root.to_path_buf(),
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
                crate::cage::CageConfig::default(),
            )),
            tx,
            rx,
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

    async fn request(&mut self, action: WorkspaceActionPayload) -> Vec<ServerMessage> {
        handle_workspace_action(&self.ctx(), action).await;
        let mut messages = Vec::new();
        while let Ok(message) = self.rx.try_recv() {
            messages.push(message);
        }
        messages
    }

    async fn rows(&self) -> BTreeMap<String, Row> {
        let mut rows = BTreeMap::new();
        let summaries = self.store.summaries().await.expect("summaries");
        for summary in summaries {
            let data = self
                .store
                .workspaces()
                .get(&summary.id)
                .await
                .expect("get")
                .expect("row");
            rows.insert(
                summary.id,
                Row {
                    name: data.name,
                    description: data.description,
                    root_dir: data.root_dir,
                    archived: data.archived_at.is_some(),
                },
            );
        }
        rows
    }
}

const TOKEN: &str = "gho_test_token";

#[derive(Clone, Debug)]
struct Hit {
    method: String,
    path: String,
    auth: String,
    accept: String,
    version: String,
    body: String,
}

struct Api {
    hits: Mutex<Vec<Hit>>,
    polls: std::sync::atomic::AtomicUsize,
    /// 0 pending-then-token, 1 access_denied, 2 expired_token, 3 pending forever, 4 slow_down then token.
    poll_mode: std::sync::atomic::AtomicU8,
    user_fail: std::sync::atomic::AtomicBool,
    list_many: std::sync::atomic::AtomicBool,
}

fn serve(api: Arc<Api>) -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for incoming in listener.incoming() {
            let Ok(stream) = incoming else { continue };
            let api = api.clone();
            std::thread::spawn(move || handle_client(stream, api));
        }
    });
    port
}

fn handle_client(mut stream: std::net::TcpStream, api: Arc<Api>) {
    use std::io::{Read, Write};
    let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(3)));
    let mut buf = Vec::new();
    let mut tmp = [0u8; 4096];
    let (method, path, auth, accept, version, body) = loop {
        match stream.read(&mut tmp) {
            Ok(0) | Err(_) => return,
            Ok(n) => buf.extend_from_slice(&tmp[..n]),
        }
        let Some(split) = buf.windows(4).position(|w| w == b"\r\n\r\n") else {
            continue;
        };
        let head = String::from_utf8_lossy(&buf[..split]).into_owned();
        let mut lines = head.lines();
        let Some(request) = lines.next() else { return };
        let mut parts = request.split_whitespace();
        let method = parts.next().unwrap_or("").to_string();
        let path = parts.next().unwrap_or("").to_string();
        let mut auth = String::new();
        let mut accept = String::new();
        let mut version = String::new();
        let mut length = 0usize;
        for line in lines {
            let Some((name, value)) = line.split_once(':') else {
                continue;
            };
            let value = value.trim();
            if name.eq_ignore_ascii_case("authorization") {
                auth = value.to_string();
            } else if name.eq_ignore_ascii_case("accept") {
                accept = value.to_string();
            } else if name.eq_ignore_ascii_case("x-github-api-version") {
                version = value.to_string();
            } else if name.eq_ignore_ascii_case("content-length") {
                length = value.parse().unwrap_or(0);
            }
        }
        let start = split + 4;
        while buf.len() < start + length {
            match stream.read(&mut tmp) {
                Ok(0) | Err(_) => return,
                Ok(n) => buf.extend_from_slice(&tmp[..n]),
            }
        }
        let body = String::from_utf8_lossy(&buf[start..start + length]).into_owned();
        break (method, path, auth, accept, version, body);
    };
    if path.starts_with("/login") || path.starts_with("/user") || path.starts_with("/repos") {
        api.hits.lock().unwrap().push(Hit {
            method: method.clone(),
            path: path.clone(),
            auth,
            accept,
            version,
            body: body.clone(),
        });
    }
    let response = reply(&api, &method, &path, &body);
    let _ = stream.write_all(response.as_bytes());
}

fn reply(api: &Api, method: &str, path: &str, body: &str) -> String {
    let json = |status: u16, body: &str| {
        format!(
            "HTTP/1.1 {status} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
    };
    if path == "/login/device/code" && method == "POST" {
        return json(
            200,
            r#"{"device_code":"devicecode123","user_code":"WDJB-MJHT","verification_uri":"https://github.com/login/device","verification_uri_complete":"https://github.com/login/device?user_code=WDJB-MJHT","expires_in":900,"interval":0}"#,
        );
    }
    if path == "/login/oauth/access_token" && method == "POST" {
        let n = api.polls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let mode = api.poll_mode.load(std::sync::atomic::Ordering::SeqCst);
        if mode == 1 {
            return json(200, r#"{"error":"access_denied"}"#);
        }
        if mode == 2 {
            return json(200, r#"{"error":"expired_token"}"#);
        }
        if mode == 3 || (mode == 0 && n == 0) {
            return json(200, r#"{"error":"authorization_pending"}"#);
        }
        if mode == 4 && n == 0 {
            return json(200, r#"{"error":"slow_down","interval":1}"#);
        }
        return json(
            200,
            &format!(r#"{{"access_token":"{TOKEN}","token_type":"bearer","scope":"repo"}}"#),
        );
    }
    if path == "/user" {
        if api.user_fail.load(std::sync::atomic::Ordering::SeqCst) {
            return json(401, r#"{"message":"Bad credentials"}"#);
        }
        return json(200, r#"{"login":"octocat"}"#);
    }
    if path.starts_with("/user/repos") {
        let page = query_page(path);
        if api.list_many.load(std::sync::atomic::Ordering::SeqCst) {
            if page == 1 {
                let names: Vec<String> = (0..100)
                    .map(|i| format!(r#"{{"full_name":"octocat/r{i:03}"}}"#))
                    .collect();
                return json(200, &format!("[{}]", names.join(",")));
            }
            if page == 2 {
                return json(200, r#"[{"full_name":"octocat/r100"}]"#);
            }
            return json(200, "[]");
        }
        return json(
            200,
            r#"[{"full_name":"octocat/alpha"},{"full_name":"octocat/widgets"},{"full_name":""}]"#,
        );
    }
    if let Some(rest) = repo_rest(path) {
        return repo_reply(method, rest, json);
    }
    let _ = body;
    json(404, r#"{"message":"not found"}"#)
}

fn query_page(path: &str) -> u32 {
    let query = match path.split_once('?') {
        Some((_, query)) => query,
        None => return 1,
    };
    for part in query.split('&') {
        if let Some(value) = part.strip_prefix("page=") {
            return value.parse().unwrap_or(1);
        }
    }
    1
}

fn repo_rest(path: &str) -> Option<&str> {
    for prefix in ["/repos/acme/widgets", "/repos/octocat/widgets"] {
        if path == prefix {
            return Some("");
        }
        if let Some(rest) = path.strip_prefix(prefix) {
            if rest.starts_with('/') {
                return Some(rest);
            }
        }
    }
    None
}

fn repo_reply(method: &str, rest: &str, json: impl Fn(u16, &str) -> String) -> String {
    if rest == "/forks" && method == "POST" {
        return json(
            202,
            r#"{"full_name":"octocat/widgets","name":"widgets","owner":{"login":"octocat"},"default_branch":"main"}"#,
        );
    }
    json(404, r#"{"message":"not found"}"#)
}

fn snapshot_ids(messages: &[ServerMessage]) -> Vec<String> {
    messages
        .iter()
        .filter_map(|message| match message {
            ServerMessage::WorkspaceSnapshot { workspace } => Some(workspace.id.clone()),
            _ => None,
        })
        .collect()
}

fn errors(messages: &[ServerMessage]) -> Vec<(ErrorCode, String)> {
    messages
        .iter()
        .filter_map(|message| match message {
            ServerMessage::Error { code, message }
            | ServerMessage::GithubOperationFailed { code, message } => {
                Some((code.clone(), message.clone()))
            }
            _ => None,
        })
        .collect()
}

fn git_test(dir: &Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .args([
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.com",
            "-c",
            "commit.gpgSign=false",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn paths_of(api: &Api, method: &str, needle: &str) -> usize {
    api.hits
        .lock()
        .unwrap()
        .iter()
        .filter(|hit| hit.method == method && hit.path.contains(needle))
        .count()
}

#[tokio::test]
async fn github_clone_push_and_register() {
    match std::net::TcpListener::bind("127.0.0.1:0") {
        Ok(listener) => drop(listener),
        Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => {
            eprintln!("skipping github clone/push test: loopback unavailable: {error}");
            return;
        }
        Err(error) => panic!("could not verify loopback: {error}"),
    }
    let dir = TempDir::new().expect("temp");
    let root = dir.path().join("clones");
    fs::create_dir_all(&root).unwrap();
    let token_file = dir.path().join("token");
    let api = Arc::new(Api {
        hits: Mutex::new(Vec::new()),
        polls: std::sync::atomic::AtomicUsize::new(0),
        poll_mode: std::sync::atomic::AtomicU8::new(0),
        user_fail: std::sync::atomic::AtomicBool::new(false),
        list_many: std::sync::atomic::AtomicBool::new(false),
    });
    let port = serve(api.clone());
    let base = format!("http://127.0.0.1:{port}");
    let mut world = World::open(dir.path()).await;
    world.runtime.github = crate::workspaces::github::GithubConfig {
        api_base: base.clone(),
        login_base: base.clone(),
        projects_root: root.clone(),
        token_path: token_file.clone(),
        client_id: "Ov23liTestClientId0000".into(),
        ..Default::default()
    };
    let kept_dir = dir.path().join("kept");
    fs::create_dir_all(&kept_dir).unwrap();
    let kept = world
        .request(WorkspaceActionPayload::RegisterWorkspace {
            path: kept_dir.to_string_lossy().into_owned(),
            name: Some("Kept".into()),
        })
        .await;
    assert_eq!(snapshot_ids(&kept).len(), 1, "{kept:?}");
    let before = world.rows().await;

    let rejected = world
        .request(WorkspaceActionPayload::CloneGithubWorkspace {
            spec: "https://gitlab.com/acme/widgets".into(),
        })
        .await;
    assert!(snapshot_ids(&rejected).is_empty());
    let rejected_fork = world
        .request(WorkspaceActionPayload::ForkGithubWorkspace {
            spec: "https://gitlab.com/acme/widgets".into(),
        })
        .await;
    assert!(snapshot_ids(&rejected_fork).is_empty());
    assert!(
        api.hits.lock().unwrap().is_empty(),
        "a rejected spec does not call GitHub: {:?}",
        api.hits.lock().unwrap()
    );
    assert_eq!(world.rows().await, before);

    let signed_out = world
        .request(WorkspaceActionPayload::CloneGithubWorkspace {
            spec: "acme/widgets".into(),
        })
        .await;
    assert!(errors(&signed_out)
        .iter()
        .any(|(_, message)| message.contains("sign in")));
    assert!(api.hits.lock().unwrap().is_empty());
    let signed_out_fork = world
        .request(WorkspaceActionPayload::ForkGithubWorkspace {
            spec: "acme/widgets".into(),
        })
        .await;
    assert!(errors(&signed_out_fork)
        .iter()
        .any(|(_, message)| message.contains("sign in")));
    assert_eq!(paths_of(&api, "POST", "/forks"), 0);
    let listed_out = world.request(WorkspaceActionPayload::ListGithubRepos).await;
    assert!(errors(&listed_out)
        .iter()
        .any(|(_, message)| message.contains("sign in")));
    assert!(listed_out
        .iter()
        .all(|message| !matches!(message, ServerMessage::GithubRepos { .. })));
    assert_eq!(paths_of(&api, "GET", "/user/repos"), 0);

    assert!(api.hits.lock().unwrap().is_empty());

    let added = world
        .request(WorkspaceActionPayload::StartGithubLogin)
        .await;
    let hits = api.hits.lock().unwrap().clone();
    let device = hits
        .iter()
        .find(|hit| hit.path == "/login/device/code")
        .unwrap();
    assert!(
        device.body.contains("client_id=Ov23liTestClientId0000"),
        "{}",
        device.body
    );
    assert!(device.body.contains("scope=repo"), "{}", device.body);
    assert!(device.version == "2026-03-10", "{}", device.version);
    let polls: Vec<_> = hits
        .iter()
        .filter(|hit| hit.path == "/login/oauth/access_token")
        .collect();
    assert!(polls.len() >= 2, "{polls:?}");
    assert!(polls
        .iter()
        .all(|poll| poll.body.contains("client_id=Ov23liTestClientId0000")));
    assert!(polls[1].body.contains("grant_type="));
    assert!(polls[1].body.contains("device_code=devicecode123"));
    assert!(added.iter().any(|message| matches!(
        message,
        ServerMessage::GithubLogin { user_code, verification_uri }
            if user_code == "WDJB-MJHT"
                && verification_uri == "https://github.com/login/device?user_code=WDJB-MJHT"
    )));
    assert!(added.iter().any(|message| matches!(
        message,
        ServerMessage::GithubAccount { login } if login == "octocat"
    )));
    assert_eq!(fs::read_to_string(&token_file).unwrap().trim(), TOKEN);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&token_file).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }
    let user = hits.iter().find(|hit| hit.path == "/user").unwrap();
    assert_eq!(user.auth, format!("Bearer {TOKEN}"));
    assert_eq!(user.accept, "application/vnd.github+json");

    api.hits.lock().unwrap().clear();
    let listed = world.request(WorkspaceActionPayload::ListGithubRepos).await;
    assert!(
        listed.iter().any(|message| matches!(
            message,
            ServerMessage::GithubRepos { repos }
                if repos == &["octocat/alpha".to_string(), "octocat/widgets".to_string()]
        )),
        "{listed:?}"
    );
    let list_hits = api.hits.lock().unwrap().clone();
    let list_hit = list_hits
        .iter()
        .find(|hit| hit.method == "GET" && hit.path.contains("/user/repos"))
        .unwrap();
    assert!(
        list_hit.path.contains("affiliation=owner"),
        "{}",
        list_hit.path
    );
    assert!(list_hit.path.contains("per_page=100"), "{}", list_hit.path);
    assert!(list_hit.path.contains("sort=updated"), "{}", list_hit.path);
    assert!(list_hit.path.contains("page=1"), "{}", list_hit.path);
    assert_eq!(list_hit.auth, format!("Bearer {TOKEN}"));
    assert_eq!(list_hit.accept, "application/vnd.github+json");
    assert_eq!(list_hit.version, "2026-03-10");
    assert_eq!(paths_of(&api, "GET", "/user/repos"), 1);
    api.list_many
        .store(true, std::sync::atomic::Ordering::SeqCst);
    api.hits.lock().unwrap().clear();
    let many = world.request(WorkspaceActionPayload::ListGithubRepos).await;
    match many.iter().find_map(|message| match message {
        ServerMessage::GithubRepos { repos } => Some(repos.clone()),
        _ => None,
    }) {
        Some(repos) => {
            assert_eq!(repos.len(), 101, "{repos:?}");
            assert_eq!(repos[0], "octocat/r000");
            assert_eq!(repos[100], "octocat/r100");
        }
        None => panic!("missing GithubRepos: {many:?}"),
    }
    assert_eq!(paths_of(&api, "GET", "/user/repos"), 2);
    api.list_many
        .store(false, std::sync::atomic::Ordering::SeqCst);

    fs::write(&token_file, "keep-me").unwrap();
    api.hits.lock().unwrap().clear();
    api.polls.store(0, std::sync::atomic::Ordering::SeqCst);
    api.poll_mode.store(0, std::sync::atomic::Ordering::SeqCst);
    api.user_fail
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let bad_user = world
        .request(WorkspaceActionPayload::StartGithubLogin)
        .await;
    api.user_fail
        .store(false, std::sync::atomic::Ordering::SeqCst);
    assert!(bad_user
        .iter()
        .all(|message| !matches!(message, ServerMessage::GithubAccount { .. })));
    assert!(errors(&bad_user)
        .iter()
        .any(|(_, message)| message.contains("Bad credentials")));
    assert_eq!(fs::read_to_string(&token_file).unwrap(), "keep-me");
    fs::write(&token_file, TOKEN).unwrap();

    api.polls.store(0, std::sync::atomic::Ordering::SeqCst);
    api.poll_mode.store(1, std::sync::atomic::Ordering::SeqCst);
    let denied = world
        .request(WorkspaceActionPayload::StartGithubLogin)
        .await;
    assert!(denied
        .iter()
        .all(|message| !matches!(message, ServerMessage::GithubAccount { .. })));
    assert!(errors(&denied)
        .iter()
        .any(|(_, message)| message.contains("access denied")));
    assert_eq!(fs::read_to_string(&token_file).unwrap().trim(), TOKEN);
    api.polls.store(0, std::sync::atomic::Ordering::SeqCst);
    api.poll_mode.store(2, std::sync::atomic::Ordering::SeqCst);
    let expired = world
        .request(WorkspaceActionPayload::StartGithubLogin)
        .await;
    assert!(expired
        .iter()
        .all(|message| !matches!(message, ServerMessage::GithubAccount { .. })));
    assert!(errors(&expired)
        .iter()
        .any(|(_, message)| message.contains("expired")));
    assert_eq!(fs::read_to_string(&token_file).unwrap().trim(), TOKEN);
    api.polls.store(0, std::sync::atomic::Ordering::SeqCst);
    api.poll_mode.store(3, std::sync::atomic::Ordering::SeqCst);
    let timed_out = world
        .request(WorkspaceActionPayload::StartGithubLogin)
        .await;
    assert!(timed_out
        .iter()
        .all(|message| !matches!(message, ServerMessage::GithubAccount { .. })));
    assert!(errors(&timed_out)
        .iter()
        .any(|(_, message)| message.contains("authorization timed out")));
    assert!(api.polls.load(std::sync::atomic::Ordering::SeqCst) >= 30);
    assert_eq!(fs::read_to_string(&token_file).unwrap().trim(), TOKEN);
    api.polls.store(0, std::sync::atomic::Ordering::SeqCst);
    api.poll_mode.store(4, std::sync::atomic::Ordering::SeqCst);
    let slowed = std::time::Instant::now();
    let slowed_login = world
        .request(WorkspaceActionPayload::StartGithubLogin)
        .await;
    assert!(slowed.elapsed() >= std::time::Duration::from_secs(1));
    assert!(slowed_login.iter().any(|message| matches!(
        message,
        ServerMessage::GithubAccount { login } if login == "octocat"
    )));
    assert_eq!(fs::read_to_string(&token_file).unwrap().trim(), TOKEN);
    api.poll_mode.store(0, std::sync::atomic::Ordering::SeqCst);

    // Real local repositories exercise Git's index, ignores, history, modes,
    // symlinks and non-fast-forward rejection; GitHub login remains HTTP-mocked.
    let git_root = dir.path().join("remotes");
    let seed = dir.path().join("seed");
    fs::create_dir_all(&seed).unwrap();
    git_test(&seed, &["init", "-b", "main"]);
    fs::write(seed.join("README.md"), "hello\n").unwrap();
    fs::write(seed.join(".gitignore"), "target/\n").unwrap();
    fs::write(seed.join("run.sh"), "#!/bin/sh\necho hello\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(seed.join("run.sh"), fs::Permissions::from_mode(0o755)).unwrap();
        std::os::unix::fs::symlink("README.md", seed.join("readme-link")).unwrap();
    }
    git_test(&seed, &["add", "."]);
    git_test(&seed, &["commit", "-m", "Initial"]);
    for owner in ["acme", "octocat"] {
        let parent = git_root.join(owner);
        fs::create_dir_all(&parent).unwrap();
        git_test(
            &parent,
            &["clone", "--bare", seed.to_str().unwrap(), "widgets.git"],
        );
    }
    let git_base = format!("file://{}", git_root.display());
    world.runtime.github.git_base = git_base;
    api.hits.lock().unwrap().clear();
    let failed = world
        .request(WorkspaceActionPayload::CloneGithubWorkspace {
            spec: "acme/missing".into(),
        })
        .await;
    assert!(snapshot_ids(&failed).is_empty());
    assert!(!root.join("acme/missing").exists());
    assert_eq!(world.rows().await, before);
    let mismatch = root.join("acme/widgets");
    fs::create_dir_all(&mismatch).unwrap();
    fs::write(mismatch.join("keep.txt"), "keep").unwrap();
    let mismatched = world
        .request(WorkspaceActionPayload::CloneGithubWorkspace {
            spec: "acme/widgets".into(),
        })
        .await;
    assert!(snapshot_ids(&mismatched).is_empty());
    assert_eq!(
        fs::read_to_string(mismatch.join("keep.txt")).unwrap(),
        "keep"
    );
    fs::remove_dir_all(&mismatch).unwrap();
    api.hits.lock().unwrap().clear();
    let cloned = world
        .request(WorkspaceActionPayload::CloneGithubWorkspace {
            spec: "  acme/widgets  ".into(),
        })
        .await;
    let ids = snapshot_ids(&cloned);
    assert_eq!(ids.len(), 1, "{cloned:?}");
    let workspace_id = ids[0].clone();
    let checkout = fs::canonicalize(root.join("acme").join("widgets")).unwrap();
    let rows = world.rows().await;
    let row = rows.get(&workspace_id).expect("registered");
    assert_eq!(row.name, "acme/widgets");
    assert_eq!(row.description, "github:acme/widgets");
    assert_eq!(PathBuf::from(&row.root_dir), checkout);
    assert_eq!(
        fs::read_to_string(checkout.join("README.md")).unwrap(),
        "hello\n"
    );
    assert!(checkout.join(".git").is_dir());
    assert!(!checkout.join(".ri-github.json").exists());
    assert_eq!(git_test(&checkout, &["status", "--porcelain"]), "");
    assert!(!fs::read_to_string(checkout.join(".git/config"))
        .unwrap()
        .contains(TOKEN));
    assert!(
        api.hits.lock().unwrap().is_empty(),
        "clone uses git, not REST tree/blob reads"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_ne!(
            fs::metadata(checkout.join("run.sh"))
                .unwrap()
                .permissions()
                .mode()
                & 0o111,
            0
        );
        assert_eq!(
            fs::read_link(checkout.join("readme-link")).unwrap(),
            PathBuf::from("README.md")
        );
    }
    assert_eq!(rows.len(), before.len() + 1);

    let again = world
        .request(WorkspaceActionPayload::CloneGithubWorkspace {
            spec: "acme/widgets".into(),
        })
        .await;
    assert_eq!(snapshot_ids(&again), vec![workspace_id.clone()]);
    assert!(
        api.hits.lock().unwrap().is_empty(),
        "the second request reuses the git checkout"
    );
    assert_eq!(world.rows().await.get(&workspace_id), Some(row));

    let prior = world.rows().await;
    world
        .db
        .ensure_session_in_workspace("kept-session", "")
        .await
        .unwrap();
    world
        .db
        .append_message(
            "kept-session",
            0,
            &MessageRow {
                entry_id: "entry-kept".into(),
                parent_id: "kept-session".into(),
                entry_type: ri_sdk::message::EntryKind::Message,
                role: ri_sdk::message::MessageRole::User,
                content: "keep me".into(),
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
            },
        )
        .await
        .unwrap();
    let mut current = Some(Arc::new(SessionManager::create(
        world.db.pool().clone().into(),
        &world.cwd,
        Some("prior-github"),
        None,
    )));
    let mut model = ActiveModelState::from_model_config(&world.model_config);
    let mut profile = ActiveProfileState::new();
    {
        let ctx = world.ctx();
        super::workspaces::handle_newsession_in_workspace(
            &ctx,
            &mut current,
            &mut model,
            &mut profile,
            workspace_id.clone(),
        )
        .await;
    }
    let working = direct_tool_working_dir(&world.db, current.as_ref())
        .await
        .unwrap();
    assert_ne!(
        working, checkout,
        "a new Git session must run in its own worktree, not the shared clone"
    );
    let session_id = current
        .as_ref()
        .expect("created session")
        .get_session_id()
        .to_string();
    assert_eq!(
        working,
        checkout.join(".git").join("ri-worktrees").join(&session_id)
    );
    assert_eq!(world.rows().await, prior);
    let kept_messages = world.db.get_messages("kept-session").await.unwrap();
    assert_eq!(kept_messages[0].content, "keep me");

    api.hits.lock().unwrap().clear();
    let quiet = world
        .request(WorkspaceActionPayload::PushGithubWorkspace {
            workspace_id: workspace_id.clone(),
        })
        .await;
    assert!(quiet.iter().any(|message| matches!(message, ServerMessage::GithubPush { message, .. } if message.contains("Nothing"))));
    assert_eq!(paths_of(&api, "PATCH", "/git/refs/"), 0);
    assert_eq!(world.rows().await, prior);

    fs::write(checkout.join("NOTES.txt"), "note").unwrap();
    api.hits.lock().unwrap().clear();
    let pushed = world
        .request(WorkspaceActionPayload::PushGithubWorkspace {
            workspace_id: workspace_id.clone(),
        })
        .await;
    let push_msgs: Vec<_> = pushed
        .iter()
        .filter_map(|message| match message {
            ServerMessage::GithubPush {
                workspace_id,
                message,
            } => Some((workspace_id.clone(), message.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(push_msgs.len(), 1, "{pushed:?}");
    assert_eq!(push_msgs[0].0, workspace_id);
    assert!(push_msgs[0].1.contains("acme/widgets"));
    let remote = git_root.join("acme/widgets.git");
    assert_eq!(git_test(&remote, &["show", "main:NOTES.txt"]), "note");
    assert_eq!(git_test(&checkout, &["status", "--porcelain"]), "");
    fs::create_dir_all(checkout.join("target")).unwrap();
    fs::write(checkout.join("target/ignored"), "build artifact").unwrap();
    assert_eq!(git_test(&checkout, &["status", "--porcelain"]), "");
    assert_eq!(world.rows().await, prior);

    // Local commits made through bash are pushed too, even with a clean tree.
    fs::write(checkout.join("local.txt"), "local commit").unwrap();
    git_test(&checkout, &["add", "local.txt"]);
    git_test(&checkout, &["commit", "-m", "Local"]);
    let committed = world
        .request(WorkspaceActionPayload::PushGithubWorkspace {
            workspace_id: workspace_id.clone(),
        })
        .await;
    assert!(
        committed
            .iter()
            .any(|m| matches!(m, ServerMessage::GithubPush { .. })),
        "{committed:?}"
    );
    assert_eq!(
        git_test(&remote, &["show", "main:local.txt"]),
        "local commit"
    );

    // Advance the remote independently, then verify we preserve local edits.
    let other = dir.path().join("other");
    git_test(dir.path(), &["clone", remote.to_str().unwrap(), "other"]);
    fs::write(other.join("remote.txt"), "remote edit").unwrap();
    git_test(&other, &["add", "."]);
    git_test(&other, &["commit", "-m", "Remote"]);
    git_test(&other, &["push", "origin", "main"]);
    let remote_head = git_test(&remote, &["rev-parse", "main"]);
    fs::write(checkout.join("NOTES.txt"), "changed").unwrap();
    let moved = world
        .request(WorkspaceActionPayload::PushGithubWorkspace {
            workspace_id: workspace_id.clone(),
        })
        .await;
    assert!(moved
        .iter()
        .all(|m| !matches!(m, ServerMessage::GithubPush { .. })));
    assert!(
        errors(&moved)
            .iter()
            .any(|(_, m)| m.contains("branch moved")),
        "{moved:?}"
    );
    assert_eq!(git_test(&remote, &["rev-parse", "main"]), remote_head);
    assert_eq!(
        fs::read_to_string(checkout.join("NOTES.txt")).unwrap(),
        "changed"
    );
    assert_eq!(world.rows().await, prior);
    // Reconcile through normal git without discarding that local edit.
    git_test(&checkout, &["merge", "--ff-only", "FETCH_HEAD"]);

    let saved_origin = git_test(&checkout, &["config", "--get", "remote.origin.url"]);
    git_test(
        &checkout,
        &[
            "config",
            "remote.origin.url",
            "https://github.com/else/widgets.git",
        ],
    );
    let origin = world
        .request(WorkspaceActionPayload::PushGithubWorkspace {
            workspace_id: workspace_id.clone(),
        })
        .await;
    assert!(
        errors(&origin)
            .iter()
            .any(|(_, m)| m.contains("origin does not match")),
        "{origin:?}"
    );
    assert_eq!(git_test(&remote, &["rev-parse", "main"]), remote_head);
    git_test(&checkout, &["config", "remote.origin.url", &saved_origin]);

    // An editable local Git config must not run helpers on the server.
    let marker = dir.path().join("filter-ran");
    git_test(
        &checkout,
        &[
            "config",
            "filter.evil.clean",
            &format!("touch {}; cat", marker.display()),
        ],
    );
    fs::write(checkout.join(".gitattributes"), "README.md filter=evil\n").unwrap();
    let unsafe_config = world
        .request(WorkspaceActionPayload::PushGithubWorkspace {
            workspace_id: workspace_id.clone(),
        })
        .await;
    assert!(
        errors(&unsafe_config)
            .iter()
            .any(|(_, m)| m.contains("filter.evil.clean")),
        "{unsafe_config:?}"
    );
    assert!(!marker.exists());
    assert_eq!(git_test(&remote, &["rev-parse", "main"]), remote_head);
    git_test(&checkout, &["config", "--remove-section", "filter.evil"]);
    fs::remove_file(checkout.join(".gitattributes")).unwrap();

    // Remote rejection after commit creation leaves the local commit intact.
    let hook = remote.join("hooks/pre-receive");
    fs::write(&hook, "#!/bin/sh\necho rejected >&2\nexit 1\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
        let refused = world
            .request(WorkspaceActionPayload::PushGithubWorkspace {
                workspace_id: workspace_id.clone(),
            })
            .await;
        assert!(
            errors(&refused).iter().any(|(_, m)| m.contains("rejected")),
            "{refused:?}"
        );
        assert_eq!(git_test(&remote, &["rev-parse", "main"]), remote_head);
        assert_eq!(git_test(&checkout, &["show", "HEAD:NOTES.txt"]), "changed");
    }
    fs::remove_file(hook).unwrap();
    fs::remove_file(checkout.join("NOTES.txt")).unwrap();
    let deleted = world
        .request(WorkspaceActionPayload::PushGithubWorkspace {
            workspace_id: workspace_id.clone(),
        })
        .await;
    assert!(
        deleted
            .iter()
            .any(|m| matches!(m, ServerMessage::GithubPush { .. })),
        "{deleted:?}"
    );
    assert!(!git_test(&remote, &["ls-tree", "--name-only", "main"])
        .lines()
        .any(|p| p == "NOTES.txt"));
    assert_eq!(world.rows().await, prior);

    let missing = world
        .request(WorkspaceActionPayload::PushGithubWorkspace {
            workspace_id: "missing-workspace".into(),
        })
        .await;
    assert!(errors(&missing)
        .iter()
        .any(|(code, _)| *code == ErrorCode::SessionNotFound));

    let plain_dir = dir.path().join("plain");
    fs::create_dir_all(&plain_dir).unwrap();
    api.hits.lock().unwrap().clear();
    let registered = world
        .request(WorkspaceActionPayload::RegisterWorkspace {
            path: plain_dir.to_string_lossy().into_owned(),
            name: Some("Plain".into()),
        })
        .await;
    let plain_id = snapshot_ids(&registered);
    assert_eq!(plain_id.len(), 1, "{registered:?}");
    assert_eq!(
        world.rows().await.get(&plain_id[0]).unwrap().description,
        ""
    );
    let unmarked = world
        .request(WorkspaceActionPayload::PushGithubWorkspace {
            workspace_id: plain_id[0].clone(),
        })
        .await;
    assert!(unmarked
        .iter()
        .all(|message| !matches!(message, ServerMessage::GithubPush { .. })));
    assert!(errors(&unmarked)
        .iter()
        .any(|(_, message)| message.contains("not a github project")));
    assert_eq!(paths_of(&api, "PATCH", "/git/refs/"), 0);

    let origin_dir = dir.path().join("already");
    git_test(dir.path(), &["clone", remote.to_str().unwrap(), "already"]);
    git_test(
        &origin_dir,
        &[
            "remote",
            "set-url",
            "origin",
            "https://github.com/acme/widgets.git",
        ],
    );
    let marked = world
        .request(WorkspaceActionPayload::RegisterWorkspace {
            path: origin_dir.to_string_lossy().into_owned(),
            name: Some("Already".into()),
        })
        .await;
    let marked_id = snapshot_ids(&marked);
    assert_eq!(
        world.rows().await.get(&marked_id[0]).unwrap().description,
        "github:acme/widgets"
    );

    // A directory that is not a Git checkout is refused, and left exactly as it
    // was. The marker that used to describe an API snapshot no longer exists,
    // so there is nothing to convert from.
    git_test(
        &git_root.join("acme"),
        &["clone", "--bare", seed.to_str().unwrap(), "legacy.git"],
    );
    let legacy = root.join("acme/legacy");
    fs::create_dir_all(&legacy).unwrap();
    fs::write(legacy.join("README.md"), "my edited readme").unwrap();
    fs::write(legacy.join("new.txt"), "my new file").unwrap();
    fs::write(
        legacy.join(".ri-github.json"),
        r#"{"owner":"acme","repo":"legacy","branch":"main","commit":"unused"}"#,
    )
    .unwrap();
    let registered_legacy = world
        .request(WorkspaceActionPayload::RegisterWorkspace {
            path: legacy.to_string_lossy().into_owned(),
            name: Some("Legacy".into()),
        })
        .await;
    let legacy_ids = snapshot_ids(&registered_legacy);
    let refused = world
        .request(WorkspaceActionPayload::CloneGithubWorkspace {
            spec: "acme/legacy".into(),
        })
        .await;
    assert!(snapshot_ids(&refused).is_empty(), "{refused:?}");
    assert!(
        refused
            .iter()
            .any(|message| format!("{message:?}").contains("not a Git checkout")),
        "{refused:?}"
    );
    // The user's files are untouched: refusing is not a destructive migration.
    assert_eq!(
        fs::read_to_string(legacy.join("README.md")).unwrap(),
        "my edited readme"
    );
    assert_eq!(
        fs::read_to_string(legacy.join("new.txt")).unwrap(),
        "my new file"
    );
    assert!(!legacy.join(".git").exists());
    let _ = legacy_ids;
    world
        .store
        .workspaces()
        .archive(&workspace_id)
        .await
        .unwrap();
    let archived_rows = world.rows().await;
    assert!(archived_rows.get(&workspace_id).unwrap().archived);
    api.hits.lock().unwrap().clear();
    let archived_push = world
        .request(WorkspaceActionPayload::PushGithubWorkspace {
            workspace_id: workspace_id.clone(),
        })
        .await;
    assert!(archived_push
        .iter()
        .all(|message| !matches!(message, ServerMessage::GithubPush { .. })));
    assert_eq!(paths_of(&api, "PATCH", "/git/refs/"), 0);
    assert_eq!(world.rows().await, archived_rows);
    let archived_clone = world
        .request(WorkspaceActionPayload::CloneGithubWorkspace {
            spec: "acme/widgets".into(),
        })
        .await;
    assert!(snapshot_ids(&archived_clone).is_empty());
    assert!(errors(&archived_clone)
        .iter()
        .any(|(_, message)| message.contains("archived")));
    assert_eq!(paths_of(&api, "GET", "/git/trees/"), 0);
    assert!(world.rows().await.get(&workspace_id).unwrap().archived);

    api.hits.lock().unwrap().clear();
    let forked = world
        .request(WorkspaceActionPayload::ForkGithubWorkspace {
            spec: "acme/widgets".into(),
        })
        .await;
    let fork_ids = snapshot_ids(&forked);
    assert_eq!(fork_ids.len(), 1, "{forked:?}");
    assert_eq!(paths_of(&api, "POST", "/forks"), 1);
    assert_eq!(paths_of(&api, "GET", "/git/trees/"), 0);
    let fork_row = world.rows().await.get(&fork_ids[0]).unwrap().clone();
    assert_eq!(fork_row.name, "octocat/widgets");
    assert_eq!(fork_row.description, "github:octocat/widgets");
    let fork_checkout = fs::canonicalize(root.join("octocat").join("widgets")).unwrap();
    assert_eq!(PathBuf::from(&fork_row.root_dir), fork_checkout);
    assert_eq!(
        fs::read_to_string(fork_checkout.join("README.md")).unwrap(),
        "hello\n"
    );

    api.hits.lock().unwrap().clear();
    let own = world
        .request(WorkspaceActionPayload::ForkGithubWorkspace {
            spec: "octocat/widgets".into(),
        })
        .await;
    assert_eq!(snapshot_ids(&own), fork_ids);
    assert_eq!(paths_of(&api, "POST", "/forks"), 0);
    assert_eq!(paths_of(&api, "GET", "/git/trees/"), 0);
}
