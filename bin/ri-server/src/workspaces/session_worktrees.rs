//! Managed Git checkout lifecycle for project sessions.
use crate::server::db::Database;
use anyhow::{Context, Result};
use base64::Engine as _;
use ri_cage::policy::schema::{FsMode, FsRule};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};
use tokio::sync::watch;

/// Refreshing the default branch must not stall session creation when the
/// remote is slow or unreachable.
const FETCH_TIMEOUT: Duration = Duration::from_secs(30);

/// A default-branch refresh this recent is reused instead of asking the remote
/// again. Creating a session must not cost a network round trip every time, and
/// a burst of new sessions (or a prefetch immediately before one) would
/// otherwise fetch the same branch once per session. The window is therefore
/// also the bound on how far behind the remote a forked session can be.
const REFRESH_TL: Duration = Duration::from_secs(60);

/// How long a session creation lets a refresh it overlaps finish after the
/// checkout. A refresh needs two round trips to the remote — measured at ~400 ms
/// to GitHub from here, where one request's first byte alone costs ~190 ms - so
/// waiting for it is the difference between an instant session and a visibly
/// slow one. This window only decides whether a refresh that is already in
/// flight may still be folded into the session: a refresh that misses it leaves
/// the session on the commit already on disk and lands in the cache for the
/// next one, so no outcome depends on the clock.
const REFRESH_GRACE: Duration = Duration::from_millis(50);

/// Warming is best effort: a session that arrives while a prefetch runs shares
/// its fetch, so a prefetch gives up well before the budget a session creation
/// is allowed. The refresh itself keeps running after a waiter gives up.
const PREFETCH_TIMEOUT: Duration = Duration::from_secs(5);

/// The commit a refresh resolved, or the reason it could not. Shared with every
/// waiter through a [`watch`] channel, which lets a caller look at the result
/// without consuming it and without cancelling the fetch when it stops waiting.
type Outcome = Result<String, String>;

struct Refresh {
    commit: String,
    at: Instant,
}

/// Refresh state of one remote-tracking branch: the last commit a refresh
/// resolved, and the refresh currently running, if any. Sharing the running
/// refresh is what keeps concurrent session creations down to a single fetch.
#[derive(Default)]
struct SlotState {
    last: Option<Refresh>,
    in_flight: Option<watch::Receiver<Option<Outcome>>>,
}

/// One slot per repository and remote-tracking ref. The outer map hands out the
/// slot; the slot's own lock guards its state.
type RefreshSlot = std::sync::Arc<tokio::sync::Mutex<SlotState>>;

fn refresh_slots() -> &'static tokio::sync::Mutex<std::collections::HashMap<String, RefreshSlot>> {
    static SLOTS: std::sync::OnceLock<
        tokio::sync::Mutex<std::collections::HashMap<String, RefreshSlot>>,
    > = std::sync::OnceLock::new();
    SLOTS.get_or_init(|| tokio::sync::Mutex::new(std::collections::HashMap::new()))
}

async fn refresh_slot(key: String) -> RefreshSlot {
    refresh_slots().lock().await.entry(key).or_default().clone()
}

/// Render a slot key for a repository and its remote-tracking ref.
fn refresh_key(common: &Path, tracking: &str) -> String {
    format!("{}|{tracking}", common.display())
}

/// Drop the cached refresh for one ref, so a test can reach the branch where the
/// window has passed without waiting it out. Nothing outside tests uses this.
#[cfg(test)]
pub(crate) async fn forget_refresh(common: &Path, tracking: &str) {
    refresh_slots()
        .lock()
        .await
        .remove(&refresh_key(common, tracking));
}

/// Test-only view of what the cache holds, so a handler test can wait for a
/// prefetch without reaching into the map.
#[cfg(test)]
pub(crate) async fn cached_refresh(common: &Path, tracking: &str) -> Option<String> {
    let slot = {
        let slots = refresh_slots().lock().await;
        slots.get(&refresh_key(common, tracking))?.clone()
    };
    let state = slot.lock().await;
    state.last.as_ref().map(|refresh| refresh.commit.clone())
}

fn command(dir: &Path) -> tokio::process::Command {
    let mut command = tokio::process::Command::new("git");
    command
        .arg("-C")
        .arg(dir)
        .kill_on_drop(true)
        .stdin(Stdio::null());
    // A server launched from a Git hook must not inherit its index/repository.
    for (key, _) in std::env::vars_os() {
        if key.to_string_lossy().starts_with("GIT_") {
            command.env_remove(key);
        }
    }
    command.env("GIT_TERMINAL_PROMPT", "0");
    #[cfg(test)]
    {
        command.env("GIT_CONFIG_NOSYSTEM", "1");
        command.env("GIT_CONFIG_SYSTEM", "/dev/null");
        command.env("GIT_CONFIG_GLOBAL", "/dev/null");
    }
    command
}

async fn run(
    mut command: tokio::process::Command,
    args: &[&str],
    timeout: Duration,
) -> Result<String> {
    command.args(args);
    let output = tokio::time::timeout(timeout, command.output())
        .await
        .context("Git operation timed out")?
        .context("run git")?;
    anyhow::ensure!(
        output.status.success(),
        "git {}: {}",
        args.join(" "),
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(String::from_utf8(output.stdout)?
        .trim_end_matches(['\r', '\n'])
        .to_string())
}

async fn git(dir: &Path, args: &[&str]) -> Result<String> {
    run(command(dir), args, Duration::from_secs(120)).await
}

/// Git that may talk to a remote. Credentials never reach the remote URL or
/// the repository config: a GitHub token is scoped to github.com, and
/// inherited credential helpers are disabled so a fetch cannot prompt.
async fn git_remote(dir: &Path, args: &[&str], token: Option<&str>) -> Result<String> {
    let mut command = command(dir);
    command.args([
        "-c",
        "credential.helper=",
        "-c",
        "core.hooksPath=/dev/null",
        "-c",
        "gc.auto=0",
    ]);
    if let Some(token) = token {
        let authorization =
            base64::engine::general_purpose::STANDARD.encode(format!("x-access-token:{token}"));
        command
            .env("GIT_CONFIG_COUNT", "1")
            .env("GIT_CONFIG_KEY_0", "http.https://github.com/.extraheader")
            .env(
                "GIT_CONFIG_VALUE_0",
                format!("Authorization: Basic {authorization}"),
            );
    }
    run(command, args, FETCH_TIMEOUT).await
}

async fn default_remote(root: &Path) -> Option<String> {
    let remotes = git(root, &["remote"]).await.ok()?;
    let remotes: Vec<&str> = remotes
        .lines()
        .map(str::trim)
        .filter(|remote| !remote.is_empty())
        .collect();
    if remotes.contains(&"origin") {
        return Some("origin".into());
    }
    if let Ok(branch) = git(root, &["branch", "--show-current"]).await {
        if !branch.is_empty() {
            let key = format!("branch.{branch}.remote");
            if let Ok(remote) = git(root, &["config", "--get", &key]).await {
                if remotes.contains(&remote.as_str()) {
                    return Some(remote);
                }
            }
        }
    }
    remotes.first().map(|remote| remote.to_string())
}

/// The remote's default branch, preferring the local symbolic ref so the
/// common case needs no extra round trip. Falls back to main/master when the
/// remote cannot be asked (offline, no credentials).
async fn default_branch(root: &Path, remote: &str, token: Option<&str>) -> Option<String> {
    let prefix = format!("{remote}/");
    if let Ok(head) = git(
        root,
        &[
            "symbolic-ref",
            "--quiet",
            "--short",
            &format!("refs/remotes/{remote}/HEAD"),
        ],
    )
    .await
    {
        if let Some(branch) = head
            .strip_prefix(&prefix)
            .filter(|branch| !branch.is_empty())
        {
            return Some(branch.to_string());
        }
    }
    if let Ok(output) = git_remote(
        root,
        &["ls-remote", "--symref", "--", remote, "HEAD"],
        token,
    )
    .await
    {
        for line in output.lines() {
            let Some(rest) = line.strip_prefix("ref: ") else {
                continue;
            };
            let Some((target, name)) = rest.split_once('\t') else {
                continue;
            };
            if name == "HEAD" {
                if let Some(branch) = target
                    .strip_prefix("refs/heads/")
                    .filter(|branch| !branch.is_empty())
                {
                    return Some(branch.to_string());
                }
            }
        }
    }
    for candidate in ["main", "master"] {
        if git(
            root,
            &[
                "rev-parse",
                "--verify",
                "--quiet",
                &format!("refs/remotes/{remote}/{candidate}"),
            ],
        )
        .await
        .is_ok()
        {
            return Some(candidate.to_string());
        }
    }
    None
}

/// What a caller may do about the commit for a remote-tracking branch: it is
/// already known, or a refresh is running whose result the caller can share.
enum Awaiting {
    Ready(String),
    InFlight(watch::Receiver<Option<Outcome>>),
}

/// Fetch `branch` from `remote` and point its remote-tracking ref at it.
async fn fetch_default(
    root: &Path,
    remote: &str,
    branch: &str,
    tracking: &str,
    token: Option<&str>,
) -> Result<String> {
    let refspec = format!("+refs/heads/{branch}:{tracking}");
    git_remote(
        root,
        &[
            "fetch",
            "--quiet",
            "--no-tags",
            "--no-recurse-submodules",
            remote,
            &refspec,
        ],
        token,
    )
    .await
    .map_err(|error| {
        anyhow::anyhow!(
            "could not refresh {remote}/{branch}: {}",
            redact(error, token)
        )
    })?;
    git(
        root,
        &["rev-parse", "--verify", &format!("{tracking}^{{commit}}")],
    )
    .await
    .with_context(|| format!("no commit for {remote}/{branch}"))
}

/// Answer from the cache, join a refresh that is already running, or start one.
///
/// Keeping the fetch in a spawned task rather than in the caller's own future is
/// what lets a session creation stop waiting for a slow remote without killing
/// the fetch: the refresh still lands in the cache, so the session after next
/// forks it, and a session that gave up never leaves a half-run fetch behind.
async fn begin_refresh(
    root: &Path,
    common: &Path,
    remote: &str,
    branch: &str,
    token: Option<&str>,
) -> Awaiting {
    let tracking = format!("refs/remotes/{remote}/{branch}");
    let key = refresh_key(common, &tracking);
    let slot = refresh_slot(key.clone()).await;
    let mut state = slot.lock().await;
    if let Some(refresh) = state
        .last
        .as_ref()
        .filter(|refresh| refresh.at.elapsed() < REFRESH_TL)
    {
        return Awaiting::Ready(refresh.commit.clone());
    }
    if let Some(in_flight) = &state.in_flight {
        return Awaiting::InFlight(in_flight.clone());
    }
    let (sender, receiver) = watch::channel(None);
    state.in_flight = Some(receiver.clone());
    drop(state);

    let root = root.to_path_buf();
    let remote = remote.to_string();
    let branch = branch.to_string();
    let token = token.map(str::to_string);
    tokio::spawn(async move {
        let outcome = fetch_default(&root, &remote, &branch, &tracking, token.as_deref())
            .await
            .map_err(|error| format!("{error:#}"));
        if let Err(error) = &outcome {
            // A session that gave up on this refresh is long gone; the error is
            // still worth recording, since the next session will ask again.
            log::debug!("refresh {tracking}: {error}");
        }
        let slot = refresh_slot(key).await;
        let mut state = slot.lock().await;
        if let Ok(commit) = &outcome {
            state.last = Some(Refresh {
                commit: commit.clone(),
                at: Instant::now(),
            });
        }
        state.in_flight = None;
        drop(state);
        let _ = sender.send(Some(outcome));
    });
    Awaiting::InFlight(receiver)
}

/// Watch a refresh until it publishes a result, for at most `patience`.
async fn settle(
    mut refresh: watch::Receiver<Option<Outcome>>,
    patience: Duration,
) -> Option<Outcome> {
    tokio::time::timeout(patience, async move {
        loop {
            let published = refresh.borrow().clone();
            if let Some(outcome) = published {
                return outcome;
            }
            if refresh.changed().await.is_err() {
                return Err("refresh was abandoned".to_string());
            }
        }
    })
    .await
    .ok()
}

/// Make `refs/remotes/<remote>/<branch>` current and return its commit, waiting
/// as long as a fetch takes. A refresh younger than [`REFRESH_TL`] is reused: the
/// caller gets the commit that refresh resolved, with no network traffic and no
/// second `git` process.
async fn refreshed_default(
    root: &Path,
    common: &Path,
    remote: &str,
    branch: &str,
    token: Option<&str>,
) -> Result<String> {
    match begin_refresh(root, common, remote, branch, token).await {
        Awaiting::Ready(commit) => Ok(commit),
        Awaiting::InFlight(refresh) => match settle(refresh, FETCH_TIMEOUT).await {
            Some(Ok(commit)) => Ok(commit),
            Some(Err(error)) => Err(anyhow::anyhow!(error)),
            None => anyhow::bail!("Git operation timed out"),
        },
    }
}

/// Resolve `root`'s remote and default branch and refresh that branch.
async fn refresh_default_branch(root: &Path, common: &Path, token: Option<&str>) -> Result<()> {
    let Some(remote) = default_remote(root).await else {
        return Ok(());
    };
    let Some(branch) = default_branch(root, &remote, token).await else {
        return Ok(());
    };
    refreshed_default(root, common, &remote, &branch, token).await?;
    Ok(())
}

/// The remote's default branch and the commit the repository already has for it,
/// read from local refs alone: naming the branch and its commit must not cost a
/// round trip when both answers are already on disk.
async fn local_default_branch(root: &Path, remote: &str) -> Option<(String, String)> {
    let prefix = format!("{remote}/");
    let refs = git(
        root,
        &[
            "for-each-ref",
            "--format=%(refname:short)\t%(symref)\t%(objectname)",
            &format!("refs/remotes/{remote}"),
        ],
    )
    .await
    .ok()?;
    let mut named = None;
    let mut commits: std::collections::HashMap<&str, &str> = std::collections::HashMap::new();
    for line in refs.lines() {
        let mut fields = line.split('\t');
        let (Some(short), Some(symref), Some(commit)) =
            (fields.next(), fields.next(), fields.next())
        else {
            continue;
        };
        if short == format!("{remote}/HEAD") {
            named = symref
                .strip_prefix(&format!("refs/remotes/{prefix}"))
                .filter(|branch| !branch.is_empty())
                .map(str::to_string);
            continue;
        }
        if let Some(branch) = short.strip_prefix(&prefix) {
            commits.insert(branch, commit);
        }
    }
    let branch = match named {
        Some(named) => named,
        None => ["main", "master"]
            .into_iter()
            .find(|candidate| commits.contains_key(candidate))?
            .to_string(),
    };
    let commit = commits.get(branch.as_str())?;
    Some((branch, commit.to_string()))
}

/// The commit a new session forks, decided without waiting on the network.
///
/// New sessions fork the latest default-branch commit, not whatever the
/// registered checkout happens to have checked out (which may be a stale local
/// main or an unrelated branch). A repository with no remote has no other
/// main-like commit, so it forks its local HEAD.
enum Base {
    /// Already refreshed: fork this and ask nothing.
    Fresh(String),
    /// Fork this now; a refresh is running that may supersede it.
    Optimistic {
        commit: String,
        refresh: watch::Receiver<Option<Outcome>>,
    },
    /// Nothing local to fork: the refresh has to land first.
    Pending(watch::Receiver<Option<Outcome>>),
}

/// Decide the base and get a refresh moving, without awaiting the network.
///
/// The refresh is what makes a fork current, and it is also the only part of
/// session creation that talks to the remote. It is therefore started here and
/// awaited by the caller only as long as [`REFRESH_GRACE`] allows, so the time
/// it needs overlaps the worktree checkout instead of adding to it.
async fn plan_base(root: &Path, common: &Path, head: &str, token: Option<&str>) -> Result<Base> {
    let Some(remote) = default_remote(root).await else {
        return Ok(Base::Fresh(head.to_string()));
    };
    let (branch, local) = match local_default_branch(root, &remote).await {
        Some((branch, commit)) => (branch, Some(commit)),
        None => {
            let branch = default_branch(root, &remote, token)
                .await
                .with_context(|| {
                    format!("cannot tell which branch {remote} publishes as its default")
                })?;
            (branch, None)
        }
    };
    Ok(
        match begin_refresh(root, common, &remote, &branch, token).await {
            Awaiting::Ready(commit) => Base::Fresh(commit),
            Awaiting::InFlight(refresh) => match local {
                Some(commit) => Base::Optimistic { commit, refresh },
                None => Base::Pending(refresh),
            },
        },
    )
}

/// Resolve a registered project to its canonical root and common Git directory,
/// or `None` when it is not a non-bare Git checkout.
async fn project_dirs(root: &Path) -> Result<Option<(PathBuf, PathBuf)>> {
    if !root.ancestors().any(|dir| dir.join(".git").exists())
        || (root.join("HEAD").is_file() && root.join("objects").is_dir())
    {
        return Ok(None);
    }
    let root = root.canonicalize().context("resolve project directory")?;
    let common = git(
        &root,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )
    .await?;
    Ok(Some((root, Path::new(&common).canonicalize()?)))
}

/// Refresh a project's default branch so the next session in it forks without
/// waiting on the network. Best effort: the session that follows reports its own
/// errors, and a client that never opens a session wastes one fetch.
pub(crate) fn prefetch(root: &Path, token: Option<String>) -> tokio::task::JoinHandle<()> {
    let root = root.to_path_buf();
    tokio::spawn(async move {
        let warmed = tokio::time::timeout(PREFETCH_TIMEOUT, warm(&root, token.as_deref())).await;
        match warmed {
            Ok(Ok(())) => {}
            Ok(Err(error)) => log::debug!("prefetch {}: {error:#}", root.display()),
            Err(_) => log::debug!(
                "prefetch {}: gave up after {PREFETCH_TIMEOUT:?}",
                root.display()
            ),
        }
    })
}

/// Refresh every registered project in the background. Called when a client asks
/// what is running: the app is in use, so warming now keeps the next new session
/// free of network latency.
pub(crate) async fn prefetch_registered(db: &Database, token: Option<String>) {
    use crate::workspaces::WorkspaceStore;
    let store = WorkspaceStore::new(db.pool().clone(), WorkspaceStore::default_base_dir());
    let Ok(summaries) = store.summaries().await else {
        return;
    };
    let repo = store.workspaces();
    let workspaces =
        futures::future::join_all(summaries.iter().map(|summary| repo.get(&summary.id))).await;
    for workspace in workspaces.into_iter().filter_map(|r| r.ok().flatten()) {
        if workspace.archived_at.is_some()
            || !workspace.ssh_command.is_empty()
            || workspace.root_dir.is_empty()
        {
            continue;
        }
        drop(prefetch(Path::new(&workspace.root_dir), token.clone()));
    }
}

async fn warm(root: &Path, token: Option<&str>) -> Result<()> {
    let Some((root, common)) = project_dirs(root).await? else {
        return Ok(());
    };
    refresh_default_branch(&root, &common, token).await
}

/// Git errors quote the remote URL, which may carry a token; keep it out of
/// messages that reach the client.
fn redact(error: anyhow::Error, token: Option<&str>) -> String {
    match token {
        Some(token) => format!("{error:#}").replace(token, "[redacted]"),
        None => format!("{error:#}"),
    }
}

/// Undo a half-made session: the checkout and the branch created with it, so a
/// creation that fails leaves neither behind.
async fn discard_worktree(root: &Path, checkout: &Path, branch: &str) {
    let path = checkout.to_str().unwrap_or_default();
    let _ = git(root, &["worktree", "remove", "--force", path]).await;
    let _ = git(root, &["branch", "--delete", "--force", branch]).await;
}

/// Provision before creating/publishing any session rows. Only registered
/// Git projects opt in; old sessions and the unregistered General cwd do not.
///
/// The session forks the newest default-branch commit the repository already
/// has, and the refresh that keeps that current runs underneath the checkout: a
/// refresh needs two network round trips (~400 ms to GitHub here), so a session
/// that waited for one could never be instant. A refresh that lands inside the
/// checkout is folded in; one that lands later is cached for the next session.
/// Only a repository with no default branch on disk waits for the network,
/// because only then is there nothing to fork.
pub(crate) async fn provision(
    root: &Path,
    session_id: &str,
    token: Option<&str>,
) -> Result<Option<SessionWorktree>> {
    if !root.ancestors().any(|dir| dir.join(".git").exists()) {
        anyhow::ensure!(
            !(root.join("HEAD").is_file() && root.join("objects").is_dir()),
            "bare repositories cannot be used as session projects"
        );
        return Ok(None);
    }
    let root = root.canonicalize().context("resolve project directory")?;
    // One `git` invocation answers all three questions: each extra process costs
    // more than the answer it carries.
    let resolved = git(
        &root,
        &[
            "rev-parse",
            "--path-format=absolute",
            "--show-toplevel",
            "--git-common-dir",
            "HEAD^{commit}",
        ],
    )
    .await
    .context("Git project needs an initial commit before creating a session")?;
    let mut resolved = resolved.lines();
    let repo_dir = resolved.next().context("Git project has no top level")?;
    let common_dir = resolved
        .next()
        .context("Git project has no common directory")?;
    let head = resolved.next().context("Git project has no commit")?;
    let common = Path::new(common_dir).canonicalize()?;
    // Deciding the base also starts the refresh, so the fetch runs while the
    // worktree below is checked out rather than before it.
    let planned = plan_base(&root, &common, head, token).await?;
    let subdir = root
        .strip_prefix(Path::new(repo_dir))
        .context("project outside Git checkout")?;
    let repo_dir = repo_dir.to_string();
    let checkout = common.join("ri-worktrees").join(session_id);
    std::fs::create_dir_all(checkout.parent().context("worktree parent")?)?;
    let branch = format!("ri/session-{session_id}");
    let (base, refresh) = match planned {
        Base::Fresh(commit) => (commit, None),
        // Nothing on disk to fork: this session is the one that has to wait.
        Base::Pending(refresh) => match settle(refresh, FETCH_TIMEOUT).await {
            Some(Ok(commit)) => (commit, None),
            Some(Err(error)) => return Err(anyhow::anyhow!(error)),
            None => anyhow::bail!("Git operation timed out"),
        },
        Base::Optimistic { commit, refresh } => (commit, Some(refresh)),
    };
    git(
        &root,
        &[
            "-c",
            "core.hooksPath=/dev/null",
            "worktree",
            "add",
            "-b",
            &branch,
            checkout.to_str().context("non-UTF8 worktree path")?,
            &base,
        ],
    )
    .await?;
    // A refresh that lands inside the checkout is still honoured: the worktree is
    // untouched, so catching up costs a reset instead of a second session. One
    // that fails or is still running leaves the session on the commit that was
    // already on disk — `begin_refresh` logs the failure and the next session asks
    // again - because a remote that cannot be reached must not cost the session.
    let (fresh, git_dir) = tokio::join!(
        async {
            match refresh {
                Some(refresh) => settle(refresh, REFRESH_GRACE).await,
                None => None,
            }
        },
        git(&checkout, &["rev-parse", "--absolute-git-dir"]),
    );
    let git_dir = match git_dir {
        Ok(path) => path,
        Err(error) => {
            discard_worktree(&root, &checkout, &branch).await;
            return Err(error);
        }
    };
    if let Some(Ok(fresh)) = fresh {
        if fresh != base {
            if let Err(error) = git(&checkout, &["reset", "--hard", "--quiet", &fresh]).await {
                discard_worktree(&root, &checkout, &branch).await;
                return Err(error);
            }
        }
    }
    Ok(Some(SessionWorktree {
        session_id: session_id.to_string(),
        repo_dir,
        common_dir: common.to_str().context("non-UTF8 Git path")?.to_string(),
        checkout_dir: checkout.to_str().unwrap().to_string(),
        git_dir,
        branch,
        subdir: subdir
            .to_str()
            .context("non-UTF8 project subdirectory")?
            .to_string(),
    }))
}

pub(crate) async fn get(db: &Database, id: &str) -> Result<Option<SessionWorktree>> {
    Ok(
        sqlx::query_as("SELECT * FROM session_worktrees WHERE session_id = ?")
            .bind(id)
            .fetch_optional(db.read_pool())
            .await?,
    )
}

pub(crate) async fn all(db: &Database) -> Result<Vec<SessionWorktree>> {
    Ok(sqlx::query_as("SELECT * FROM session_worktrees")
        .fetch_all(db.read_pool())
        .await?)
}

#[derive(Clone, Debug, sqlx::FromRow)]
pub(crate) struct SessionWorktree {
    pub session_id: String,
    pub repo_dir: String,
    pub common_dir: String,
    pub checkout_dir: String,
    pub git_dir: String,
    pub branch: String,
    pub subdir: String,
}

impl SessionWorktree {
    pub(crate) fn working_dir(&self) -> PathBuf {
        let checkout = Path::new(&self.checkout_dir);
        // `join("")` would leave a trailing separator, and callers compare
        // this path with the one the archive notice prints.
        if self.subdir.is_empty() {
            checkout.to_path_buf()
        } else {
            checkout.join(&self.subdir)
        }
    }

    pub(crate) fn git_rules(&self) -> Vec<FsRule> {
        let common = Path::new(&self.common_dir);
        let rule = |path: PathBuf, write| FsRule {
            path: path.to_string_lossy().into_owned(),
            mode: FsMode {
                read: true,
                write,
                exec: false,
            },
        };
        let mut rules = vec![
            // Subdirectory projects still need Git's checkout root.
            FsRule {
                path: self.checkout_dir.clone(),
                mode: FsMode::all(),
            },
            rule(PathBuf::from(&self.git_dir), true),
        ];
        for path in ["objects", "refs", "logs/refs"] {
            rules.push(rule(common.join(path), true));
        }
        for path in [
            "HEAD",
            "config",
            "config.worktree",
            "packed-refs",
            "shallow",
            "info",
            "description",
        ] {
            rules.push(rule(common.join(path), false));
        }
        // Never grant the common Git ancestor: it contains sibling checkouts
        // and their private worktree administration/index files.
        rules
    }

    pub(crate) async fn save(&self, tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>) -> Result<()> {
        sqlx::query("INSERT INTO session_worktrees (session_id, repo_dir, common_dir, checkout_dir, git_dir, branch, subdir) VALUES (?, ?, ?, ?, ?, ?, ?)")
            .bind(&self.session_id).bind(&self.repo_dir).bind(&self.common_dir)
            .bind(&self.checkout_dir).bind(&self.git_dir).bind(&self.branch).bind(&self.subdir)
            .execute(&mut **tx).await?;
        Ok(())
    }

    /// Verify ownership before Git is allowed to remove or reuse a directory.
    async fn validate(&self) -> Result<()> {
        let checkout = Path::new(&self.checkout_dir);
        anyhow::ensure!(
            checkout.canonicalize()? == checkout,
            "managed worktree path was replaced: {}",
            checkout.display()
        );
        let (git_dir, common) = tokio::try_join!(
            git(checkout, &["rev-parse", "--absolute-git-dir"]),
            git(
                checkout,
                &["rev-parse", "--path-format=absolute", "--git-common-dir"],
            ),
        )?;
        anyhow::ensure!(
            git_dir == self.git_dir,
            "managed worktree Git directory changed"
        );
        anyhow::ensure!(
            Path::new(&common).canonicalize()? == Path::new(&self.common_dir),
            "managed worktree repository changed"
        );
        Ok(())
    }

    /// Returns a retention reason, or None when the checkout was removed.
    pub(crate) async fn archive(&self) -> Result<Option<String>> {
        let checkout = Path::new(&self.checkout_dir);
        if !checkout.try_exists()? {
            return Ok(None);
        }
        self.validate().await?;
        if Path::new(&self.git_dir).join("locked").exists() {
            return Ok(Some("locked worktree".into()));
        }
        let (status, current_branch) = tokio::try_join!(
            git(
                checkout,
                &[
                    "status",
                    "--porcelain=v1",
                    "--ignored",
                    "--untracked-files=all",
                ],
            ),
            git(checkout, &["branch", "--show-current"]),
        )?;
        if !status.is_empty() {
            return Ok(Some("uncommitted or ignored files".into()));
        }
        if current_branch != self.branch {
            return Ok(Some(
                "checkout has switched branches or detached HEAD".into(),
            ));
        }
        // Git's own second dirty check closes the gap after status; no force.
        git(
            Path::new(&self.repo_dir),
            &["worktree", "remove", &self.checkout_dir],
        )
        .await?;
        Ok(None)
    }

    pub(crate) async fn restore(&self) -> Result<()> {
        let checkout = Path::new(&self.checkout_dir);
        if checkout.try_exists()? {
            self.validate().await?;
        } else {
            git(
                Path::new(&self.repo_dir),
                &[
                    "-c",
                    "core.hooksPath=/dev/null",
                    "worktree",
                    "add",
                    &self.checkout_dir,
                    &self.branch,
                ],
            )
            .await?;
        }
        anyhow::ensure!(
            self.working_dir().is_dir(),
            "session project subdirectory is missing"
        );
        Ok(())
    }

    /// Before a session is published no agent can have written here. Roll
    /// back only this attempt's clean checkout; never force a removal.
    pub(crate) async fn rollback(&self) {
        if let Err(error) = self.archive().await {
            log::error!("rollback session worktree {}: {error:#}", self.checkout_dir);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn test_git(dir: &Path, args: &[&str]) -> String {
        git(dir, args).await.unwrap()
    }

    async fn commit(repo: &Path, file: &str, contents: &str, message: &str) {
        std::fs::write(repo.join(file), contents).unwrap();
        test_git(repo, &["add", "."]).await;
        test_git(
            repo,
            &[
                "-c",
                "user.name=RI tests",
                "-c",
                "user.email=tests@example.test",
                "commit",
                "-m",
                message,
            ],
        )
        .await;
    }

    async fn repo(base: &Path) -> PathBuf {
        std::fs::create_dir_all(base.join("src")).unwrap();
        test_git(base, &["init", "-b", "main"]).await;
        commit(base, "src/file.txt", "initial\n", "initial").await;
        base.canonicalize().unwrap()
    }

    #[tokio::test]
    async fn provision_forks_the_refreshed_default_branch() {
        let tmp = tempfile::tempdir().unwrap();
        // Enough files that the checkout is slower than a fetch from the local
        // remote: the refresh then lands while the worktree is being checked
        // out, which is the case this test is about.
        let project = remote_project(tmp.path(), 1200).await;

        let worktree = provision(&project.registered, "session-1", None)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            test_git(Path::new(&worktree.checkout_dir), &["rev-parse", "HEAD"]).await,
            project.latest,
            "the session branch forks the refreshed default branch"
        );
        assert_eq!(
            std::fs::read_to_string(Path::new(&worktree.checkout_dir).join("src/file.txt"))
                .unwrap(),
            "latest main\n"
        );
        assert_eq!(
            test_git(&project.registered, &["rev-parse", "HEAD"]).await,
            project.stale,
            "the registered checkout never moves"
        );
    }

    /// A repository that has a remote must be refreshed before a session can
    /// fork it. Quietly forking the last fetched commit would create sessions
    /// from an old commit while reporting success, which is the bug this
    /// The refresh is the only source of a base when nothing is on disk, so a
    /// failure there still refuses the session: waiting for the network is
    /// unavoidable in exactly this case.
    #[tokio::test]
    async fn provision_refuses_a_session_when_it_has_nothing_to_fork() {
        let tmp = tempfile::tempdir().unwrap();
        let project = remote_project(tmp.path(), 0).await;
        // The default branch is still named locally, but its commit is gone, so
        // only a refresh can supply a base - and the remote is unreachable.
        test_git(&project.registered, &["update-ref", "-d", TRACKING]).await;
        break_remote(&project.registered).await;

        let error = provision(&project.registered, "session-1", None)
            .await
            .unwrap_err();
        assert!(
            format!("{error:#}").contains("could not refresh origin/main"),
            "unexpected error: {error:#}"
        );
        assert_eq!(
            test_git(&project.registered, &["rev-parse", "HEAD"]).await,
            project.stale,
            "the registered checkout never moves"
        );
        assert_eq!(
            test_git(
                &project.registered,
                &["branch", "--list", "ri/session-session-1"]
            )
            .await,
            "",
            "a refused session leaves no branch behind"
        );
    }

    /// A remote that cannot be reached must not cost the session: the fork comes
    /// from the default branch already on disk, and the failure is only logged.
    #[tokio::test]
    async fn an_unreachable_remote_still_forks_the_default_branch_on_disk() {
        let tmp = tempfile::tempdir().unwrap();
        let project = remote_project(tmp.path(), 0).await;
        break_remote(&project.registered).await;

        let worktree = provision(&project.registered, "session-1", None)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            checkout_head(&worktree).await,
            project.stale,
            "the session forks the default branch the repository already had"
        );
        assert_eq!(
            test_git(&project.registered, &["rev-parse", "HEAD"]).await,
            project.stale,
            "the registered checkout never moves"
        );
    }

    #[tokio::test]
    async fn provision_without_a_remote_forks_the_local_head() {
        let tmp = tempfile::tempdir().unwrap();
        let project = repo(&tmp.path().join("project")).await;
        let head = test_git(&project, &["rev-parse", "HEAD"]).await;
        let worktree = provision(&project, "session-1", None)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            test_git(Path::new(&worktree.checkout_dir), &["rev-parse", "HEAD"]).await,
            head
        );
    }

    /// A registered clone of a bare origin plus a second clone that authored a
    /// newer `main`: the state of a checkout whose remote has moved on.
    struct RemoteProject {
        registered: PathBuf,
        latest: String,
        stale: String,
    }

    async fn remote_project(base: &Path, files: usize) -> RemoteProject {
        let seed = repo(&base.join("seed")).await;
        if files > 0 {
            for index in 0..files {
                let dir = seed.join(format!("d{}", index % 20));
                std::fs::create_dir_all(&dir).unwrap();
                std::fs::write(dir.join(format!("f{index}.txt")), format!("{index}\n")).unwrap();
            }
            test_git(&seed, &["add", "."]).await;
            test_git(
                &seed,
                &[
                    "-c",
                    "user.name=RI tests",
                    "-c",
                    "user.email=tests@example.test",
                    "commit",
                    "-m",
                    "bulk",
                ],
            )
            .await;
        }
        let origin = base.join("origin.git");
        test_git(
            base,
            &[
                "clone",
                "--bare",
                seed.to_str().unwrap(),
                origin.to_str().unwrap(),
            ],
        )
        .await;
        let registered = base.join("registered");
        test_git(
            base,
            &[
                "clone",
                origin.to_str().unwrap(),
                registered.to_str().unwrap(),
            ],
        )
        .await;
        let author = base.join("author");
        test_git(
            base,
            &["clone", origin.to_str().unwrap(), author.to_str().unwrap()],
        )
        .await;
        commit(&author, "src/file.txt", "latest main\n", "latest main").await;
        test_git(&author, &["push", "origin", "main"]).await;
        let latest = test_git(&author, &["rev-parse", "HEAD"]).await;
        let registered = registered.canonicalize().unwrap();
        let stale = test_git(&registered, &["rev-parse", "HEAD"]).await;
        assert_ne!(latest, stale, "the remote moved ahead of the checkout");
        RemoteProject {
            registered,
            latest,
            stale,
        }
    }

    /// Detach the remote so any further fetch fails: a session that still works
    /// can only have reused a refresh it already had.
    async fn break_remote(registered: &Path) {
        test_git(
            registered,
            &["remote", "set-url", "origin", "/nonexistent/ri-test.git"],
        )
        .await;
    }

    const TRACKING: &str = "refs/remotes/origin/main";

    fn registered_common(registered: &Path) -> PathBuf {
        std::fs::canonicalize(registered.join(".git")).unwrap()
    }

    async fn checkout_head(worktree: &SessionWorktree) -> String {
        test_git(Path::new(&worktree.checkout_dir), &["rev-parse", "HEAD"]).await
    }

    /// Creating several sessions in a row must not fetch the same branch once
    /// per session: the refresh is reused, so a session created while the remote
    /// is unreachable still forks the commit that refresh resolved.
    #[tokio::test]
    async fn provision_reuses_a_refresh_inside_the_window() {
        let tmp = tempfile::tempdir().unwrap();
        let project = remote_project(tmp.path(), 0).await;
        let first = provision(&project.registered, "session-1", None)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(checkout_head(&first).await, project.latest);

        break_remote(&project.registered).await;
        let second = provision(&project.registered, "session-2", None)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            checkout_head(&second).await,
            project.latest,
            "the second session reuses the refresh instead of asking the network"
        );
        assert_eq!(
            std::fs::read_to_string(Path::new(&second.checkout_dir).join("src/file.txt")).unwrap(),
            "latest main\n"
        );
        assert_eq!(
            test_git(&project.registered, &["rev-parse", "HEAD"]).await,
            project.stale,
            "reusing a refresh never moves the registered checkout"
        );
    }

    /// Reuse is bounded in time: once the refresh is older than the window, the
    /// remote is asked again, and an unreachable remote refuses the session
    /// Reuse is bounded in time: once the window has passed the remote is asked
    /// again, and sessions fork the branch as the remote now has it.
    #[tokio::test]
    async fn an_expired_refresh_asks_the_remote_again() {
        let tmp = tempfile::tempdir().unwrap();
        let project = remote_project(tmp.path(), 0).await;
        prefetch(&project.registered, None).await.unwrap();
        assert_eq!(
            cached_refresh(&registered_common(&project.registered), TRACKING)
                .await
                .as_deref(),
            Some(project.latest.as_str()),
            "the first refresh resolves the remote's main"
        );

        // The remote moves on after the refresh was taken.
        let author = tmp.path().join("author");
        commit(&author, "src/file.txt", "newest main\n", "newest main").await;
        test_git(&author, &["push", "origin", "main"]).await;
        let newest = test_git(&author, &["rev-parse", "HEAD"]).await;

        forget_refresh(&registered_common(&project.registered), TRACKING).await;
        prefetch(&project.registered, None).await.unwrap();
        assert_eq!(
            cached_refresh(&registered_common(&project.registered), TRACKING)
                .await
                .as_deref(),
            Some(newest.as_str()),
            "an expired refresh asks the remote again"
        );

        let worktree = provision(&project.registered, "session-2", None)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            checkout_head(&worktree).await,
            newest,
            "the session forks what the new refresh resolved"
        );
    }

    /// The point of warming a project: the session that follows forks the commit
    /// the prefetch resolved, with no network traffic of its own.
    #[tokio::test]
    async fn prefetch_warms_the_default_branch_for_the_next_session() {
        let tmp = tempfile::tempdir().unwrap();
        let project = remote_project(tmp.path(), 0).await;
        prefetch(&project.registered, None).await.unwrap();

        break_remote(&project.registered).await;
        let worktree = provision(&project.registered, "session-1", None)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            checkout_head(&worktree).await,
            project.latest,
            "the warmed session forks the refreshed default branch"
        );
        assert_eq!(
            test_git(&project.registered, &["rev-parse", "HEAD"]).await,
            project.stale,
            "warming never moves the registered checkout"
        );
    }

    /// A prefetch over a project that is not a manageable Git checkout is a
    /// no-op, the same way session creation ignores it.
    #[tokio::test]
    async fn prefetch_ignores_plain_directories() {
        let tmp = tempfile::tempdir().unwrap();
        let plain = tmp.path().join("plain");
        std::fs::create_dir_all(&plain).unwrap();
        prefetch(&plain, None).await.unwrap();
        let bare = tmp.path().join("bare.git");
        test_git(tmp.path(), &["init", "--bare", bare.to_str().unwrap()]).await;
        prefetch(&bare, None).await.unwrap();
        assert!(cached_refresh(&plain, TRACKING).await.is_none());
    }

    /// Make every fetch from `registered`'s remote take `sleep` seconds before
    /// answering, optionally failing once it does. A session can only be fast in
    /// the face of this by not waiting for the refresh.
    async fn slow_remote(base: &Path, registered: &Path, sleep: u32, serve: bool) {
        use std::os::unix::fs::PermissionsExt;
        let helper = base.join("slow-upload-pack");
        let then = if serve {
            "exec git-upload-pack \"$@\""
        } else {
            "exit 1"
        };
        std::fs::write(&helper, format!("#!/bin/sh\nsleep {sleep}\n{then}\n")).unwrap();
        std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o755)).unwrap();
        test_git(
            registered,
            &[
                "config",
                "remote.origin.uploadpack",
                helper.to_str().unwrap(),
            ],
        )
        .await;
    }

    /// A refresh slower than the grace must not hold up the session: it keeps
    /// running in the background, and the session forks the newest default-branch
    /// commit the repository already had instead of waiting for a round trip.
    #[tokio::test]
    async fn a_slow_refresh_does_not_delay_the_session() {
        let tmp = tempfile::tempdir().unwrap();
        let project = remote_project(tmp.path(), 0).await;
        slow_remote(tmp.path(), &project.registered, 5, false).await;

        let started = Instant::now();
        let worktree = provision(&project.registered, "session-1", None)
            .await
            .unwrap()
            .unwrap();
        let elapsed = started.elapsed();
        assert!(
            elapsed < Duration::from_secs(1),
            "a slow refresh must not delay the session, took {elapsed:?}"
        );
        assert_eq!(
            checkout_head(&worktree).await,
            project.stale,
            "without a fresh answer the session forks the default branch on disk"
        );
    }

    /// Giving up on a refresh must not cancel it. The fetch that outlived the
    /// session lands in the cache, so the next session forks the refreshed commit
    /// without a round trip of its own.
    #[tokio::test]
    async fn a_refresh_outlives_the_session_that_gave_up_on_it() {
        let tmp = tempfile::tempdir().unwrap();
        let project = remote_project(tmp.path(), 0).await;
        slow_remote(tmp.path(), &project.registered, 1, true).await;

        let first = provision(&project.registered, "session-1", None)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            checkout_head(&first).await,
            project.stale,
            "the first session cannot wait out a one-second refresh"
        );

        let common = registered_common(&project.registered);
        let mut warmed = None;
        for _ in 0..100 {
            warmed = cached_refresh(&common, TRACKING).await;
            if warmed.is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert_eq!(
            warmed.as_deref(),
            Some(project.latest.as_str()),
            "the abandoned refresh still lands in the cache"
        );

        break_remote(&project.registered).await;
        let second = provision(&project.registered, "session-2", None)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            checkout_head(&second).await,
            project.latest,
            "the next session forks the refresh the last one gave up on"
        );
    }
}
