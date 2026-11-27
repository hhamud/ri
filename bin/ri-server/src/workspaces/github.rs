//! GitHub authentication through the REST API; workspaces are real Git checkouts.
//!
//! The user approves ri in the browser with the device flow. There is no token to paste.
//! Clone and push use Git without storing credentials in the checkout.
//! Endpoints and credential paths are supplied by the server-owned configuration.

use std::path::{Path, PathBuf};

use base64::Engine;
use ri_sdk::protocol::{
    github_marker, parse_github_marker, parse_github_spec, GithubRepo, WorkspaceData,
};
use serde::de::DeserializeOwned;

use super::WorkspaceStore;

const API_VERSION: &str = "2026-03-10";
const ACCEPT: &str = "application/vnd.github+json";

#[derive(Debug, thiserror::Error)]
pub enum GithubError {
    #[error("{0}")]
    Invalid(String),
    #[error("workspace is archived")]
    Archived,
    #[error("workspace not found")]
    NotFound,
    #[error("{0}")]
    Failed(String),
}

#[derive(Clone, Debug)]
pub struct GithubLoginPrompt {
    pub user_code: String,
    pub verification_uri: String,
    pub device_code: String,
    pub interval: u64,
}

/// Per-server GitHub configuration. Tests inject local endpoints without
/// changing the process environment or sharing a global lock.
///
/// Split by ownership: the **paths** (projects root, token file) live in the
/// `server_config` row. `client_id` defaults from `RI_GITHUB_CLIENT_ID`.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct GithubConfig {
    pub projects_root: PathBuf,
    #[serde(skip)]
    pub api_base: String,
    #[serde(skip)]
    pub login_base: String,
    pub token_path: PathBuf,
    #[serde(skip)]
    pub git_base: String,
    pub client_id: String,
}

impl Default for GithubConfig {
    fn default() -> Self {
        let home = dirs_next::home_dir().unwrap_or_else(|| PathBuf::from("."));
        Self {
            projects_root: home.join(".ri/github"),
            api_base: "https://api.github.com".into(),
            login_base: "https://github.com".into(),
            token_path: home.join(".ri/github-token"),
            git_base: "https://github.com".into(),
            client_id: std::env::var("RI_GITHUB_CLIENT_ID").unwrap_or_default(),
        }
    }
}

pub(crate) fn read_token(config: &GithubConfig) -> Option<String> {
    let text = std::fs::read_to_string(config.token_path.clone()).ok()?;
    let token = text.trim();
    if token.is_empty() {
        None
    } else {
        Some(token.to_string())
    }
}

fn write_token(config: &GithubConfig, token: &str) -> Result<(), GithubError> {
    let path = config.token_path.clone();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|err| GithubError::Failed(err.to_string()))?;
    }
    std::fs::write(&path, token).map_err(|err| GithubError::Failed(err.to_string()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = std::fs::metadata(&path)
            .map_err(|err| GithubError::Failed(err.to_string()))?
            .permissions();
        perms.set_mode(0o600);
        std::fs::set_permissions(&path, perms)
            .map_err(|err| GithubError::Failed(err.to_string()))?;
    }
    Ok(())
}

fn form_pair(key: &str, value: &str) -> String {
    format!(
        "{key}={}",
        percent_encoding::utf8_percent_encode(value, percent_encoding::NON_ALPHANUMERIC)
    )
}

async fn send(
    http: &reqwest::Client,
    method: &str,
    url: &str,
    token: Option<&str>,
    accept: &str,
    body: Option<Vec<u8>>,
    content_type: Option<&str>,
) -> Result<(reqwest::StatusCode, String), GithubError> {
    let mut request = http.request(
        method
            .parse()
            .map_err(|_| GithubError::Failed("bad method".into()))?,
        url,
    );
    request = request.header("Accept", accept);
    request = request.header("X-GitHub-Api-Version", API_VERSION);
    request = request.header("User-Agent", "ri");
    if let Some(token) = token {
        request = request.header("Authorization", format!("Bearer {token}"));
    }
    if let Some(content_type) = content_type {
        request = request.header("Content-Type", content_type);
    }
    if let Some(body) = body {
        request = request.body(body);
    }
    let response = request
        .send()
        .await
        .map_err(|err| GithubError::Failed(err.to_string()))?;
    let status = response.status();
    let text = response
        .text()
        .await
        .map_err(|err| GithubError::Failed(err.to_string()))?;
    Ok((status, text))
}

#[derive(serde::Deserialize)]
struct RepoRef {
    #[serde(default)]
    full_name: String,
}
#[derive(serde::Deserialize)]
struct UserLogin {
    #[serde(default)]
    login: String,
}
#[derive(serde::Deserialize)]
struct ForkOwner {
    #[serde(default)]
    login: String,
}
#[derive(serde::Deserialize)]
struct ForkResponse {
    #[serde(default)]
    full_name: String,
    #[serde(default)]
    owner: Option<ForkOwner>,
    #[serde(default)]
    name: String,
}
#[derive(serde::Deserialize)]
struct LoginPromptResponse {
    #[serde(default)]
    verification_uri_complete: String,
    #[serde(default)]
    verification_uri: String,
    #[serde(default)]
    user_code: String,
    #[serde(default)]
    device_code: String,
    #[serde(default = "default_interval")]
    interval: u64,
}
fn default_interval() -> u64 {
    5
}
#[derive(serde::Deserialize)]
struct TokenResponse {
    #[serde(default)]
    access_token: String,
    #[serde(default)]
    error: String,
    #[serde(default)]
    interval: Option<u64>,
}
#[derive(serde::Deserialize)]
struct ApiErrorBody {
    #[serde(default)]
    message: String,
    #[serde(default)]
    error: String,
}
async fn api<T: DeserializeOwned>(
    config: &GithubConfig,
    http: &reqwest::Client,
    method: &str,
    path: &str,
    token: &str,
    body: Option<String>,
) -> Result<T, GithubError> {
    let url = format!("{}{path}", config.api_base.as_str().trim_end_matches('/'));
    let raw = body.map(String::into_bytes);
    let content_type = raw.as_ref().map(|_| "application/json");
    let (status, text) = send(http, method, &url, Some(token), ACCEPT, raw, content_type).await?;
    if !status.is_success() {
        return Err(GithubError::Failed(api_error(status, &text)));
    }
    serde_json::from_str(&text).map_err(|err| GithubError::Failed(err.to_string()))
}

fn api_error(status: reqwest::StatusCode, text: &str) -> String {
    if let Ok(value) = serde_json::from_str::<ApiErrorBody>(text) {
        if !value.message.is_empty() {
            return format!("{status} {}", value.message);
        }
        if !value.error.is_empty() {
            return value.error;
        }
    }
    if text.trim().is_empty() {
        status.to_string()
    } else {
        format!("{status} {}", text.trim())
    }
}

fn require_token(config: &GithubConfig) -> Result<String, GithubError> {
    read_token(config).ok_or_else(|| GithubError::Invalid("sign in required".into()))
}

fn require_client_id(config: &GithubConfig) -> Result<&str, GithubError> {
    let id = config.client_id.trim();
    if id.is_empty() {
        return Err(GithubError::Invalid(
            "GitHub OAuth client_id is not configured (set RI_GITHUB_CLIENT_ID)".into(),
        ));
    }
    Ok(id)
}

pub async fn start_github_login(
    config: &GithubConfig,
    http: &reqwest::Client,
) -> Result<GithubLoginPrompt, GithubError> {
    let client_id = require_client_id(config)?;
    let body = format!(
        "{}&{}",
        form_pair("client_id", client_id),
        form_pair("scope", "repo")
    );
    let url = format!(
        "{}/login/device/code",
        config.login_base.as_str().trim_end_matches('/')
    );
    let (status, text) = send(
        http,
        "POST",
        &url,
        None,
        "application/json",
        Some(body.into_bytes()),
        Some("application/x-www-form-urlencoded"),
    )
    .await?;
    if !status.is_success() {
        return Err(GithubError::Failed(api_error(status, &text)));
    }
    let value: LoginPromptResponse =
        serde_json::from_str(&text).map_err(|err| GithubError::Failed(err.to_string()))?;
    let verification_uri = if !value.verification_uri_complete.is_empty() {
        value.verification_uri_complete
    } else if !value.verification_uri.is_empty() {
        value.verification_uri
    } else {
        return Err(GithubError::Failed("missing verification_uri".into()));
    };
    if value.user_code.is_empty() || value.device_code.is_empty() {
        return Err(GithubError::Failed("missing device login field".into()));
    }
    Ok(GithubLoginPrompt {
        user_code: value.user_code,
        verification_uri,
        device_code: value.device_code,
        interval: value.interval,
    })
}

pub async fn complete_github_login(
    config: &GithubConfig,
    http: &reqwest::Client,
    device_code: &str,
    mut interval: u64,
) -> Result<String, GithubError> {
    let client_id = require_client_id(config)?;
    for _ in 0..30 {
        if interval > 0 {
            tokio::time::sleep(std::time::Duration::from_secs(interval)).await;
        }
        let body = format!(
            "{}&{}&{}",
            form_pair("client_id", client_id),
            form_pair("device_code", device_code),
            form_pair("grant_type", "urn:ietf:params:oauth:grant-type:device_code")
        );
        let url = format!(
            "{}/login/oauth/access_token",
            config.login_base.as_str().trim_end_matches('/')
        );
        let (status, text) = send(
            http,
            "POST",
            &url,
            None,
            "application/json",
            Some(body.into_bytes()),
            Some("application/x-www-form-urlencoded"),
        )
        .await?;
        if !status.is_success() {
            return Err(GithubError::Failed(api_error(status, &text)));
        }
        let value: TokenResponse =
            serde_json::from_str(&text).map_err(|err| GithubError::Failed(err.to_string()))?;
        if !value.access_token.is_empty() {
            let login = fetch_login(config, http, &value.access_token).await?;
            write_token(config, &value.access_token)?;
            return Ok(login);
        }
        let error = if value.error.is_empty() {
            "authorization failed"
        } else {
            &value.error
        };
        match error {
            "authorization_pending" => continue,
            "slow_down" => {
                interval = value.interval.unwrap_or(interval.saturating_add(5));
            }
            "access_denied" => return Err(GithubError::Invalid("access denied".into())),
            "expired_token" => return Err(GithubError::Invalid("device code expired".into())),
            other => return Err(GithubError::Failed(other.into())),
        }
    }
    Err(GithubError::Failed("authorization timed out".into()))
}

pub async fn list_github_repos(
    config: &GithubConfig,
    http: &reqwest::Client,
) -> Result<Vec<String>, GithubError> {
    let token = require_token(config)?;
    let mut names = Vec::new();
    let mut page = 1u32;
    loop {
        let path = format!("/user/repos?affiliation=owner&per_page=100&sort=updated&page={page}");
        let items: Vec<RepoRef> = api(config, http, "GET", &path, &token, None).await?;
        let count = items.len();
        for item in items {
            if !item.full_name.is_empty() {
                names.push(item.full_name);
            }
        }
        if count < 100 {
            break;
        }
        page = page.saturating_add(1);
    }
    Ok(names)
}

async fn fetch_login(
    config: &GithubConfig,
    http: &reqwest::Client,
    token: &str,
) -> Result<String, GithubError> {
    let value: UserLogin = api(config, http, "GET", "/user", token, None).await?;
    if value.login.is_empty() {
        return Err(GithubError::Failed("missing login".into()));
    }
    Ok(value.login)
}

/// Only read when upgrading a pre-Git workspace. Unknown legacy fields are ignored.
fn git_remote(config: &GithubConfig, repo: &GithubRepo) -> String {
    let base = &config.git_base;
    format!(
        "{}/{}/{}.git",
        base.trim_end_matches('/'),
        repo.owner,
        repo.repo
    )
}

/// Credentials exist only in the server's Git subprocess environment, never its
/// arguments, origin URL, repository config, or model-triggered Bash cells.
async fn git(dest: &Path, args: &[&str], token: Option<&str>) -> Result<String, GithubError> {
    let mut cmd = tokio::process::Command::new("git");
    cmd.current_dir(dest)
        .args([
            "-c",
            "credential.helper=",
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "user.name=RI",
            "-c",
            "user.email=ri@localhost",
            "-c",
            "commit.gpgSign=false",
        ])
        .args(args)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_CONFIG_COUNT", "0")
        .env("GIT_ATTR_NOSYSTEM", "1")
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true);
    for key in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_COMMON_DIR",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
        "GIT_CONFIG",
        "GIT_CONFIG_PARAMETERS",
        "GIT_ASKPASS",
        "SSH_ASKPASS",
        "GIT_TRACE",
        "GIT_TRACE_CURL",
        "GIT_CURL_VERBOSE",
    ] {
        cmd.env_remove(key);
    }
    let authorization = token
        .map(|t| base64::engine::general_purpose::STANDARD.encode(format!("x-access-token:{t}")));
    if let Some(auth) = &authorization {
        cmd.env("GIT_CONFIG_COUNT", "1")
            .env("GIT_CONFIG_KEY_0", "http.https://github.com/.extraheader")
            .env("GIT_CONFIG_VALUE_0", format!("Authorization: Basic {auth}"));
    }
    let output = tokio::time::timeout(std::time::Duration::from_secs(300), cmd.output())
        .await
        .map_err(|_| GithubError::Failed("git operation timed out".into()))?
        .map_err(|e| GithubError::Failed(format!("cannot run git: {e}")))?;
    if !output.status.success() {
        let mut error = String::from_utf8_lossy(&output.stderr).into_owned();
        if let Some(t) = token {
            error = error.replace(t, "[redacted]");
        }
        if let Some(auth) = authorization {
            error = error.replace(&auth, "[redacted]");
        }
        return Err(GithubError::Failed(error.trim().to_string()));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

/// Server-side Git must not execute commands selected by an editable local
/// config (filters, credential helpers, includes or remote URL rewrites). Such
/// custom workflows can still run inside the model's cage, without credentials.
async fn check_server_git_config(dest: &Path) -> Result<(), GithubError> {
    let config = git(
        dest,
        &["config", "--local", "--no-includes", "--null", "--list"],
        None,
    )
    .await?;
    for entry in config.split('\0').filter(|e| !e.is_empty()) {
        let key = entry.split('\n').next().unwrap_or("");
        let safe = matches!(
            key,
            "core.repositoryformatversion"
                | "core.filemode"
                | "core.bare"
                | "core.logallrefupdates"
                | "core.ignorecase"
                | "core.precomposeunicode"
                | "core.symlinks"
                | "core.autocrlf"
                | "core.eol"
                | "core.safecrlf"
                | "remote.origin.url"
                | "remote.origin.fetch"
                | "user.name"
                | "user.email"
                | "extensions.objectformat"
        ) || key.starts_with("branch.");
        if !safe {
            return Err(GithubError::Invalid(format!(
                "repository setting {key} is unsupported by server Push; use caged Git for custom workflows"
            )));
        }
    }
    Ok(())
}

async fn check_origin(
    config: &GithubConfig,
    dest: &Path,
    repo: &GithubRepo,
) -> Result<(), GithubError> {
    // Only a standalone repository inside this workspace is accepted, not a
    // worktree whose gitdir could point outside the workspace boundary.
    if !dest.join(".git").is_dir() || dest.join(".git").is_symlink() {
        return Err(GithubError::Invalid(
            "workspace is not a git checkout".into(),
        ));
    }
    let origin = git(
        dest,
        &[
            "config",
            "--local",
            "--no-includes",
            "--get",
            "remote.origin.url",
        ],
        None,
    )
    .await?;
    if !origin.eq_ignore_ascii_case(&git_remote(config, repo)) {
        return Err(GithubError::Invalid(
            "origin does not match the github project".into(),
        ));
    }
    Ok(())
}

async fn clone_checkout(
    config: &GithubConfig,
    repo: &GithubRepo,
    dest: &Path,
    token: &str,
) -> Result<(), GithubError> {
    let parent = dest
        .parent()
        .ok_or_else(|| GithubError::Invalid("invalid checkout path".into()))?;
    std::fs::create_dir_all(parent).map_err(|e| GithubError::Failed(e.to_string()))?;
    // Clone into a temporary directory so failures cannot leave a partial checkout.
    let staging = tempfile::tempdir_in(parent).map_err(|e| GithubError::Failed(e.to_string()))?;
    let checkout = staging.path().join("checkout");
    let remote = git_remote(config, repo);
    git(
        staging.path(),
        &["clone", "--", &remote, "checkout"],
        Some(token),
    )
    .await?;
    std::fs::rename(&checkout, dest).map_err(|e| GithubError::Failed(e.to_string()))
}

/// Verify a directory that is already there, or refuse it.
///
/// An existing directory is only trusted when it is a real Git checkout of the
/// requested project: `git clone` created it, so its origin can be checked. A
/// directory that is not one (the shape the removed API-snapshot downloader
/// left behind) is refused rather than converted, because its base commit can
/// no longer be established and converting it could lose working-tree edits.
async fn ensure_checkout(
    config: &GithubConfig,
    repo: &GithubRepo,
    dest: &Path,
) -> Result<(), GithubError> {
    if dest.join(".git").exists() {
        return check_origin(config, dest, repo).await;
    }
    Err(GithubError::Invalid(
        "directory is not a Git checkout of this project; remove it or re-clone".into(),
    ))
}

fn checkout_dir(root: &Path, repo: &GithubRepo) -> PathBuf {
    root.join(&repo.owner).join(&repo.repo)
}

pub async fn fork_github_workspace(
    config: &GithubConfig,
    http: &reqwest::Client,
    store: &WorkspaceStore,
    projects_root: &Path,
    spec: &str,
) -> Result<WorkspaceData, GithubError> {
    let repo = parse_github_spec(spec).map_err(|err| GithubError::Invalid(err.to_string()))?;
    let token = require_token(config)?;
    let login = fetch_login(config, http, &token).await?;
    let target = if repo.owner.eq_ignore_ascii_case(&login) {
        format!("{}/{}", repo.owner, repo.repo)
    } else {
        let forked: ForkResponse = api(
            config,
            http,
            "POST",
            &format!("/repos/{}/{}/forks", repo.owner, repo.repo),
            &token,
            Some("{}".to_string()),
        )
        .await?;
        let full_name = if !forked.full_name.is_empty() {
            forked.full_name
        } else {
            match (forked.owner, forked.name) {
                (Some(owner), name) if !owner.login.is_empty() && !name.is_empty() => {
                    format!("{}/{}", owner.login, name)
                }
                _ => return Err(GithubError::Failed("fork has no name".into())),
            }
        };
        parse_github_spec(&full_name).map_err(|err| GithubError::Invalid(err.to_string()))?;
        full_name
    };
    let mut last = GithubError::Failed("fork is not ready".into());
    for attempt in 0..5 {
        match clone_github_workspace(config, http, store, projects_root, &target).await {
            Ok(workspace) => return Ok(workspace),
            Err(err) if attempt < 4 && fork_not_ready(&err) => {
                last = err;
                tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            }
            Err(err) => return Err(err),
        }
    }
    Err(last)
}

fn fork_not_ready(err: &GithubError) -> bool {
    let GithubError::Failed(message) = err else {
        return false;
    };
    message.contains("404")
        || message.contains("Repository not found")
        || message.contains("repository") && message.contains("not found")
}

pub async fn clone_github_workspace(
    config: &GithubConfig,
    _http: &reqwest::Client,
    store: &WorkspaceStore,
    projects_root: &Path,
    spec: &str,
) -> Result<WorkspaceData, GithubError> {
    let repo = parse_github_spec(spec).map_err(|err| GithubError::Invalid(err.to_string()))?;
    let token = require_token(config)?;
    std::fs::create_dir_all(projects_root).map_err(|err| GithubError::Failed(err.to_string()))?;
    let root =
        std::fs::canonicalize(projects_root).map_err(|err| GithubError::Failed(err.to_string()))?;
    let dest = checkout_dir(&root, &repo);
    if !dest.starts_with(&root) {
        return Err(GithubError::Invalid(
            "checkout path escapes the projects directory".into(),
        ));
    }
    // Canonicalize the owner directory before any clone or migration, so an
    // existing symlink cannot redirect writes outside the projects root.
    let parent = dest.parent().unwrap();
    std::fs::create_dir_all(parent).map_err(|e| GithubError::Failed(e.to_string()))?;
    if !std::fs::canonicalize(parent)
        .map_err(|e| GithubError::Failed(e.to_string()))?
        .starts_with(&root)
    {
        return Err(GithubError::Invalid(
            "checkout path escapes the projects directory".into(),
        ));
    }
    if dest.exists() {
        if dest.is_symlink() {
            return Err(GithubError::Invalid(
                "checkout path escapes the projects directory".into(),
            ));
        }
        ensure_checkout(config, &repo, &dest).await?;
    } else {
        clone_checkout(config, &repo, &dest, &token).await?;
    }
    let canonical =
        std::fs::canonicalize(&dest).map_err(|err| GithubError::Failed(err.to_string()))?;
    if !canonical.starts_with(&root) {
        return Err(GithubError::Invalid(
            "checkout path escapes the projects directory".into(),
        ));
    }
    let name = format!("{}/{}", repo.owner, repo.repo);
    let marker = github_marker(&repo);
    let workspace = store
        .workspaces()
        .create_at_path(&canonical.to_string_lossy(), Some(&name))
        .await
        .map_err(|err| GithubError::Failed(err.to_string()))?;
    if workspace.archived_at.is_some() {
        return Err(GithubError::Archived);
    }
    if workspace.description != marker {
        return store
            .workspaces()
            .update(&workspace.id, None, Some(&marker), None, None)
            .await
            .map_err(|err| GithubError::Failed(err.to_string()))?
            .ok_or(GithubError::NotFound);
    }
    Ok(workspace)
}

pub async fn push_github_workspace(
    config: &GithubConfig,
    _http: &reqwest::Client,
    store: &WorkspaceStore,
    workspace_id: &str,
) -> Result<String, GithubError> {
    let Some(workspace) = store
        .workspaces()
        .get(workspace_id)
        .await
        .map_err(|err| GithubError::Failed(err.to_string()))?
    else {
        return Err(GithubError::NotFound);
    };
    if workspace.archived_at.is_some() {
        return Err(GithubError::Archived);
    }
    let Some(repo) = parse_github_marker(&workspace.description) else {
        return Err(GithubError::Invalid("not a github project".into()));
    };
    if workspace.root_dir.is_empty() {
        return Err(GithubError::Invalid("workspace has no directory".into()));
    }
    let dest = PathBuf::from(&workspace.root_dir);
    let token = require_token(config)?;
    let (checkout, git_config, branch) = tokio::join!(
        ensure_checkout(config, &repo, &dest),
        check_server_git_config(&dest),
        git(&dest, &["symbolic-ref", "--quiet", "--short", "HEAD"], None),
    );
    checkout?;
    git_config?;
    let branch = branch?;
    // Check the actual remote before creating a commit. A moved branch must be
    // reconciled by the user; push is always non-forcing even if it moves later.
    let remote = git_remote(config, &repo);
    let reference = format!("refs/heads/{branch}");
    let remote_head = git(
        &dest,
        &["ls-remote", "--", &remote, &reference],
        Some(&token),
    )
    .await?;
    let mut dirty_status: Option<bool> = None;
    if let Some(remote_commit) = remote_head.split_whitespace().next() {
        git(&dest, &["fetch", "--", &remote, &reference], Some(&token)).await?;
        let (ancestors, local_head, status) = tokio::join!(
            git(&dest, &["rev-list", "HEAD..FETCH_HEAD"], None),
            git(&dest, &["rev-parse", "HEAD"], None),
            git(&dest, &["status", "--porcelain"], None),
        );
        if !ancestors?.is_empty() {
            return Err(GithubError::Invalid(
                "branch moved; fetch and reconcile before pushing".into(),
            ));
        }
        let local_head = local_head?;
        let is_dirty = !status?.is_empty();
        if local_head == remote_commit && !is_dirty {
            return Ok(format!("Nothing to push for {}/{}", repo.owner, repo.repo));
        }
        dirty_status = Some(is_dirty);
    }
    let is_dirty = match dirty_status {
        Some(dirty) => dirty,
        None => !git(&dest, &["status", "--porcelain"], None)
            .await?
            .is_empty(),
    };
    if is_dirty {
        git(&dest, &["add", "--all"], None).await?;
        git(&dest, &["commit", "-m", "Update from ri"], None).await?;
    }
    // Use the validated URL directly: a repository pushurl must not redirect
    // the server's authenticated operation to another destination.
    let refspec = format!("HEAD:{reference}");
    git(&dest, &["push", "--", &remote, &refspec], Some(&token)).await?;
    Ok(format!("Pushed {}/{}", repo.owner, repo.repo))
}

/// Mark a freshly registered directory when it already has ri's GitHub state.
pub async fn note_github_checkout(
    store: &WorkspaceStore,
    workspace: WorkspaceData,
) -> Result<WorkspaceData, GithubError> {
    if !workspace.description.is_empty() || workspace.root_dir.is_empty() {
        return Ok(workspace);
    }
    let dest = Path::new(&workspace.root_dir);
    let repo = if dest.join(".git").is_dir() {
        git(dest, &["config", "--get", "remote.origin.url"], None)
            .await
            .ok()
            .and_then(|origin| parse_github_spec(&origin).ok())
    } else {
        None
    };
    let Some(repo) = repo else {
        return Ok(workspace);
    };
    let marker = github_marker(&repo);
    store
        .workspaces()
        .update(&workspace.id, None, Some(&marker), None, None)
        .await
        .map_err(|err| GithubError::Failed(err.to_string()))?
        .ok_or(GithubError::NotFound)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(git_base: &str) -> GithubConfig {
        GithubConfig {
            git_base: git_base.to_string(),
            ..GithubConfig::default()
        }
    }

    fn git(dir: &Path, args: &[&str]) {
        let status = std::process::Command::new("git")
            .current_dir(dir)
            .args(args)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_SYSTEM", "/dev/null")
            .status()
            .expect("git");
        assert!(status.success(), "git {args:?}");
    }

    fn repo() -> ri_sdk::protocol::GithubRepo {
        parse_github_spec("acme/widgets").expect("spec")
    }

    /// A directory that is not a Git checkout is refused, not converted.
    ///
    /// The marker that used to describe an API snapshot is gone, so its base
    /// commit cannot be established any more; converting it could lose the
    /// working-tree edits it holds.
    #[tokio::test]
    async fn a_directory_that_is_not_a_checkout_is_refused_untouched() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("legacy");
        std::fs::create_dir_all(&dest).unwrap();
        std::fs::write(dest.join("README.md"), "my edits").unwrap();

        let error = ensure_checkout(&config("file:///nonexistent"), &repo(), &dest)
            .await
            .expect_err("a non-checkout must be refused");
        assert!(error.to_string().contains("not a Git checkout"), "{error}");
        assert_eq!(
            std::fs::read_to_string(dest.join("README.md")).unwrap(),
            "my edits"
        );
        assert!(
            !dest.join(".git").exists(),
            "refusing must not convert anything"
        );
    }

    /// A real checkout of the requested project is accepted.
    #[tokio::test]
    async fn a_matching_checkout_is_accepted() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("widgets");
        std::fs::create_dir_all(&dest).unwrap();
        git(&dest, &["init", "-q"]);
        let base = "file:///tmp/ri-github-test";
        git(
            &dest,
            &[
                "remote",
                "add",
                "origin",
                &format!("{base}/acme/widgets.git"),
            ],
        );

        ensure_checkout(&config(base), &repo(), &dest)
            .await
            .expect("a checkout of the requested project");
    }

    /// A checkout of something else is refused: the origin decides.
    #[tokio::test]
    async fn a_checkout_of_another_project_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("other");
        std::fs::create_dir_all(&dest).unwrap();
        git(&dest, &["init", "-q"]);
        let base = "file:///tmp/ri-github-test";
        git(
            &dest,
            &["remote", "add", "origin", &format!("{base}/acme/other.git")],
        );

        assert!(ensure_checkout(&config(base), &repo(), &dest)
            .await
            .is_err());
    }
}
