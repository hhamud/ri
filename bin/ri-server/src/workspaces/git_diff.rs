//! Real `git diff` for a workspace, or for the worktree a session works in.
//!
//! The desktop's Changes panel used to show only the last write/edit patch the
//! cage worker produced. This module answers "what does the working tree
//! actually look like" with the raw unified diff of everything tracked against
//! `HEAD`, plus `--stat` and the untracked paths. The patch is transported
//! verbatim: `ri_sdk::protocol::workspace::WorkspaceDiffData` holds no parsed
//! diff.
//!
//! Hardening, because the input is "some directory a user registered":
//!
//! * the diffed directory is resolved through the database, canonicalized, and
//!   must stay inside either the workspace root or the managed worktree
//!   checkout recorded for the session;
//! * git is spawned with an argv only (never a shell), so no path or branch can
//!   turn into an option or a command;
//! * `GIT_*` variables inherited from the server's environment are removed and
//!   replaced with values that cannot reach a global config, a credential
//!   helper, a pager or a hook;
//! * every command shares one hard deadline and a killed child, so a pathological
//!   repository cannot hold the request;
//! * stdout and stderr are read through byte caps by dedicated threads, so a
//!   huge diff neither blocks the child on a full pipe nor blows up memory, and
//!   non-UTF8 output is converted lossily instead of panicking.

use crate::server::db::Database;
use crate::workspaces::files::WorkspaceFileRepository;
use crate::workspaces::session_worktrees::{self, SessionWorktree};
use ri_sdk::protocol::workspace::WorkspaceDiffData;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Cap on the transported patch text. Longer diffs are cut at a line boundary
/// and reported with `truncated: true`.
pub(crate) const MAX_PATCH_BYTES: usize = 4 * 1024 * 1024;

/// `git diff --stat` is a summary; a few hundred KiB is already absurd.
const MAX_STAT_BYTES: usize = 256 * 1024;

/// `git status --porcelain=v1 -z` for a repository with a million changed paths.
const MAX_STATUS_BYTES: usize = 1024 * 1024;

/// Untracked paths stop here; the list is a hint, not an inventory.
const MAX_UNTRACKED: usize = 1024;

/// Hard deadline for the whole probe (three git invocations at most).
pub(crate) const DIFF_TIMEOUT: Duration = Duration::from_secs(10);

/// How long to sleep between child liveness checks inside `spawn_blocking`.
const POLL_INTERVAL: Duration = Duration::from_millis(5);

/// Caps and deadline for one probe. Tests override them to exercise truncation
/// cheaply; production always uses `Limits::default()`.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Limits {
    pub patch_bytes: usize,
    pub stat_bytes: usize,
    pub status_bytes: usize,
    pub untracked: usize,
    pub timeout: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            patch_bytes: MAX_PATCH_BYTES,
            stat_bytes: MAX_STAT_BYTES,
            status_bytes: MAX_STATUS_BYTES,
            untracked: MAX_UNTRACKED,
            timeout: DIFF_TIMEOUT,
        }
    }
}

/// Resolve the directory a workspace/session diff comes from, then diff it.
///
/// `base_dir` is the workspace store's base directory
/// (`WorkspaceStore::default_base_dir()` in production), used only to fall back
/// to `base_dir/<workspace_id>` for a workspace with no `root_dir`.
///
/// Errors here are envelope-level failures (unknown workspace, unresolvable
/// worktree record, git not runnable); a git-reported failure is carried in
/// `WorkspaceDiffData::error` instead.
pub(crate) async fn workspace_diff(
    db: &Database,
    base_dir: &Path,
    workspace_id: &str,
    session_id: Option<&str>,
) -> Result<WorkspaceDiffData, String> {
    let files = WorkspaceFileRepository {
        pool: db.pool().clone(),
        base_dir: base_dir.to_path_buf(),
    };
    let raw_root = files
        .workspace_root_for(workspace_id)
        .await
        .map_err(|error| format!("resolve workspace root: {error}"))?;
    let root = std::fs::canonicalize(&raw_root)
        .map_err(|error| format!("workspace root is unavailable: {error}"))?;

    let mut dir = root.clone();
    if let Some(session_id) = session_id {
        match session_worktrees::get(db, session_id).await {
            Ok(Some(worktree)) => {
                // Only a worktree that belongs to this workspace's repository and
                // lives in the managed worktree store is trusted. Anything else
                // (a stale row, a hand-edited record) is ignored, and the diff
                // falls back to the workspace root.
                if let Some(working) = worktree_dir_in_workspace(&root, &worktree) {
                    dir = working;
                }
            }
            Ok(None) => {}
            Err(error) => return Err(format!("load session worktree: {error}")),
        }
    }

    collect(workspace_id, &dir, Limits::default()).await
}

/// The session worktree's working directory, if it is contained in the managed
/// checkout of this workspace's repository.
fn worktree_dir_in_workspace(root: &Path, worktree: &SessionWorktree) -> Option<PathBuf> {
    let repo = std::fs::canonicalize(&worktree.repo_dir).ok()?;
    if !(root == repo.as_path() || root.starts_with(&repo)) {
        return None;
    }
    let common = std::fs::canonicalize(&worktree.common_dir).ok()?;
    let checkout = std::fs::canonicalize(&worktree.checkout_dir).ok()?;
    if !checkout.starts_with(&common) {
        return None;
    }
    let working = std::fs::canonicalize(worktree.working_dir()).ok()?;
    working.starts_with(&checkout).then_some(working)
}

/// Diff one already-resolved directory.
pub(crate) async fn collect(
    workspace_id: &str,
    dir: &Path,
    limits: Limits,
) -> Result<WorkspaceDiffData, String> {
    let workspace_id = workspace_id.to_string();
    let dir = dir.to_path_buf();
    tokio::task::spawn_blocking(move || collect_blocking(&workspace_id, &dir, limits))
        .await
        .map_err(|error| format!("git diff task failed: {error}"))?
}

fn collect_blocking(
    workspace_id: &str,
    dir: &Path,
    limits: Limits,
) -> Result<WorkspaceDiffData, String> {
    let root_dir = dir.display().to_string();
    let mut diff = WorkspaceDiffData {
        workspace_id: workspace_id.to_string(),
        root_dir,
        ..WorkspaceDiffData::default()
    };

    let Some(git_dir) = git_dir_for(dir) else {
        // Not a working tree: answer promptly and without an error, so the panel
        // can say "not a git repository" instead of showing a failure.
        return Ok(diff);
    };
    diff.is_git_repo = true;
    diff.branch = branch_for(&git_dir);

    let deadline = Instant::now() + limits.timeout;
    let base = diff_base(dir, deadline)?;

    let mut errors: Vec<String> = Vec::new();

    match run(
        &mut git_command(dir),
        &["diff", "--no-color", "--no-ext-diff", "-U3", base.as_str()],
        limits.patch_bytes,
        deadline,
    ) {
        Ok(captured) => {
            diff.truncated = captured.truncated;
            diff.diff = captured.into_text();
        }
        Err(error) => errors.push(error),
    }

    match run(
        &mut git_command(dir),
        &["diff", "--no-color", "--stat", base.as_str()],
        limits.stat_bytes,
        deadline,
    ) {
        Ok(captured) => diff.stat = captured.into_text(),
        Err(error) => errors.push(error),
    }

    match run(
        &mut git_command(dir),
        &["status", "--porcelain=v1", "-z"],
        limits.status_bytes,
        deadline,
    ) {
        Ok(captured) => diff.untracked = untracked_paths(&captured.bytes, limits.untracked),
        Err(error) => errors.push(error),
    }

    if !errors.is_empty() {
        diff.error = Some(errors.join("; "));
    }
    Ok(diff)
}

/// `HEAD`, or the empty tree when the repository has no commit yet. Diffing
/// against the empty tree still reports everything the index and the working
/// tree hold, so an unborn branch does not turn into an error.
fn diff_base(dir: &Path, deadline: Instant) -> Result<String, String> {
    let head = run(
        &mut git_command(dir),
        &["rev-parse", "--verify", "--quiet", "HEAD^{commit}"],
        128,
        deadline,
    );
    if head.is_ok() {
        return Ok("HEAD".to_string());
    }
    let empty = run(
        &mut git_command(dir),
        &["hash-object", "-t", "tree", "-w", "--stdin"],
        128,
        deadline,
    )?;
    let hash = empty.into_text().trim().to_string();
    if hash.is_empty() {
        return Err("cannot resolve an empty tree for a repository without commits".into());
    }
    Ok(hash)
}

/// `Some(git dir)` when `dir` sits inside a git working tree.
///
/// Walks up looking for `.git`, and understands the `gitdir:` file a linked
/// worktree gets instead of a directory. A bare repository (no `.git`, no
/// working tree) is deliberately not a match: there is nothing to diff.
fn git_dir_for(dir: &Path) -> Option<PathBuf> {
    for current in dir.ancestors() {
        let candidate = current.join(".git");
        if candidate.is_dir() {
            return Some(candidate);
        }
        if candidate.is_file() {
            let content = std::fs::read_to_string(&candidate).ok()?;
            let rest = content.trim().strip_prefix("gitdir:")?.trim();
            if rest.is_empty() {
                return None;
            }
            let path = PathBuf::from(rest);
            let git_dir = if path.is_absolute() {
                path
            } else {
                current.join(path)
            };
            return git_dir.is_dir().then_some(git_dir);
        }
    }
    None
}

/// The branch `HEAD` points at, or `None` for a detached HEAD.
fn branch_for(git_dir: &Path) -> Option<String> {
    let head = std::fs::read_to_string(git_dir.join("HEAD")).ok()?;
    let branch = head.trim().strip_prefix("ref: refs/heads/")?.trim();
    (!branch.is_empty()).then(|| branch.to_string())
}

/// A `git` invocation that cannot pick up configuration from the environment:
/// every inherited `GIT_*` variable is dropped, then replaced with values that
/// keep git away from user config, credentials, hooks and pages.
fn git_command(dir: &Path) -> Command {
    let mut command = Command::new("git");
    command
        .arg("-C")
        .arg(dir)
        .args([
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "core.pager=cat",
            "-c",
            "core.fsmonitor=false",
            "-c",
            "gc.auto=0",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (key, _) in std::env::vars_os() {
        if key.to_string_lossy().starts_with("GIT_") {
            command.env_remove(key);
        }
    }
    command
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_ATTR_NOSYSTEM", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_PAGER", "cat")
        .env("PAGER", "cat")
        .env("LC_ALL", "C");
    command
}

struct Captured {
    bytes: Vec<u8>,
    truncated: bool,
}

impl Captured {
    /// Lossy UTF-8, cut at the last complete line when the cap bit. A partially
    /// read line or a split multibyte character becomes U+FFFD; it never panics.
    fn into_text(self) -> String {
        let mut bytes = self.bytes;
        if self.truncated {
            if let Some(last_newline) = bytes.iter().rposition(|byte| *byte == b'\n') {
                bytes.truncate(last_newline + 1);
            }
        }
        String::from_utf8_lossy(&bytes).into_owned()
    }
}

/// Spawn `git` with `args` (argv only, no shell), wait for it under the shared
/// deadline, and kill it if the deadline passes.
fn run(
    command: &mut Command,
    args: &[&str],
    cap: usize,
    deadline: Instant,
) -> Result<Captured, String> {
    command.args(args);
    let mut child = command
        .spawn()
        .map_err(|error| format!("cannot run git: {error}"))?;
    let Some(stdout) = child.stdout.take() else {
        return Err("git stdout was not captured".into());
    };
    let Some(stderr) = child.stderr.take() else {
        return Err("git stderr was not captured".into());
    };
    // Drain both pipes on their own threads: a child must never block on a full
    // pipe buffer just because we stopped collecting at the cap.
    let out = std::thread::spawn(move || read_capped(stdout, cap));
    let err = std::thread::spawn(move || read_capped(stderr, 8 * 1024));

    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {}
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = out.join();
                let _ = err.join();
                return Err(format!("cannot run git: {error}"));
            }
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            let _ = out.join();
            let _ = err.join();
            return Err(format!(
                "git {} timed out after {:?}",
                args.first().copied().unwrap_or("diff"),
                DIFF_TIMEOUT
            ));
        }
        std::thread::sleep(POLL_INTERVAL);
    };

    let (stdout, truncated) = out.join().map_err(|_| "git output reader panicked")?;
    let stderr = err.join().map_err(|_| "git error reader panicked")?.0;
    if !status.success() {
        let message = String::from_utf8_lossy(&stderr);
        let message = message.trim();
        return Err(if message.is_empty() {
            format!("git {} failed ({status})", args.join(" "))
        } else {
            format!("git {}: {message}", args.join(" "))
        });
    }
    Ok(Captured {
        bytes: stdout,
        truncated,
    })
}

/// Read at most `cap` bytes, then keep draining so the writer never blocks.
fn read_capped(mut reader: impl Read, cap: usize) -> (Vec<u8>, bool) {
    let mut collected = Vec::new();
    let mut buffer = [0u8; 64 * 1024];
    let mut truncated = false;
    loop {
        match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => {
                if collected.len() >= cap {
                    truncated = true;
                    continue;
                }
                let take = (cap - collected.len()).min(read);
                collected.extend_from_slice(&buffer[..take]);
                if take < read {
                    truncated = true;
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    (collected, truncated)
}

/// Untracked paths from `git status --porcelain=v1 -z`.
///
/// Entries are NUL-terminated, so a byte cap can leave a partial tail that is
/// dropped rather than reported. Renames and copies put their source path in the
/// following NUL-terminated field, which is skipped.
fn untracked_paths(status: &[u8], max: usize) -> Vec<String> {
    let end = match status.iter().rposition(|byte| *byte == 0) {
        Some(index) => index + 1,
        None => return Vec::new(),
    };
    let mut records = status[..end].split(|byte| *byte == 0);
    let mut untracked = Vec::new();
    while let Some(record) = records.next() {
        if record.len() < 4 {
            continue;
        }
        let code = &record[..2];
        let path = &record[3..];
        if code[0] == b'R' || code[0] == b'C' {
            // The original path follows as its own NUL-terminated field.
            let _ = records.next();
        }
        if code == b"??" {
            untracked.push(String::from_utf8_lossy(path).into_owned());
            if untracked.len() >= max {
                break;
            }
        }
    }
    untracked
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspaces::WorkspaceStore;
    use tempfile::TempDir;

    fn test_git(dir: &Path, args: &[&str]) -> String {
        let output = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .env_remove("GIT_DIR")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_SYSTEM", "/dev/null")
            .env("GIT_AUTHOR_NAME", "RI tests")
            .env("GIT_AUTHOR_EMAIL", "tests@example.test")
            .env("GIT_COMMITTER_NAME", "RI tests")
            .env("GIT_COMMITTER_EMAIL", "tests@example.test")
            .output()
            .expect("run git");
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).trim().to_string()
    }

    fn write(path: &Path, contents: &str) {
        std::fs::write(path, contents).unwrap();
    }

    fn commit(dir: &Path, message: &str) {
        test_git(dir, &["add", "-A"]);
        test_git(dir, &["commit", "-q", "-m", message]);
    }

    /// A committed repository with `a.txt` and `b.txt`.
    fn repo(base: &Path) -> PathBuf {
        std::fs::create_dir_all(base).unwrap();
        test_git(base, &["init", "-q", "-b", "main"]);
        write(&base.join("a.txt"), "one\ntwo\n");
        write(&base.join("b.txt"), "alpha\nbeta\n");
        commit(base, "initial");
        std::fs::canonicalize(base).unwrap()
    }

    async fn diff_of(root: &Path) -> WorkspaceDiffData {
        collect("ws-1", root, Limits::default())
            .await
            .expect("collect a diff")
    }

    #[tokio::test]
    async fn a_modified_tracked_file_shows_up_in_the_patch() {
        let tmp = tempfile::tempdir().unwrap();
        let root = repo(&tmp.path().join("project"));
        write(&root.join("a.txt"), "one\ntwo changed\n");

        let diff = diff_of(&root).await;

        assert!(diff.is_git_repo);
        assert_eq!(diff.workspace_id, "ws-1");
        assert_eq!(diff.root_dir, root.display().to_string());
        assert_eq!(diff.branch.as_deref(), Some("main"));
        assert!(
            diff.diff.contains("diff --git a/a.txt b/a.txt"),
            "patch: {}",
            diff.diff
        );
        assert!(diff.diff.contains("\n-two\n"), "patch: {}", diff.diff);
        assert!(
            diff.diff.contains("\n+two changed\n"),
            "patch: {}",
            diff.diff
        );
        assert!(diff.stat.contains("1 file changed"), "stat: {}", diff.stat);
        assert!(diff.untracked.is_empty(), "untracked: {:?}", diff.untracked);
        assert!(!diff.truncated);
        assert!(diff.error.is_none(), "error: {:?}", diff.error);
    }

    #[tokio::test]
    async fn a_staged_modification_is_included_in_the_same_patch() {
        let tmp = tempfile::tempdir().unwrap();
        let root = repo(&tmp.path().join("project"));
        write(&root.join("a.txt"), "one\ntwo staged\n");
        test_git(&root, &["add", "a.txt"]);

        let staged = diff_of(&root).await;
        assert!(
            staged.diff.contains("\n+two staged\n"),
            "a staged change belongs to the patch: {}",
            staged.diff
        );

        // Staging and then editing again must still show the final worktree text.
        write(&root.join("a.txt"), "one\ntwo staged and edited\n");
        let both = diff_of(&root).await;
        assert!(
            both.diff.contains("\n+two staged and edited\n"),
            "patch: {}",
            both.diff
        );
        assert!(both.stat.contains("1 file changed"), "stat: {}", both.stat);
    }

    #[tokio::test]
    async fn an_untracked_file_is_reported_but_never_read() {
        let tmp = tempfile::tempdir().unwrap();
        let root = repo(&tmp.path().join("project"));
        write(&root.join("brand-new.txt"), "not committed\n");

        let diff = diff_of(&root).await;

        assert!(diff.is_git_repo);
        assert_eq!(diff.untracked, vec!["brand-new.txt".to_string()]);
        assert!(diff.diff.is_empty(), "patch: {}", diff.diff);
        assert!(diff.error.is_none(), "error: {:?}", diff.error);
    }

    #[tokio::test]
    async fn a_non_repository_directory_reports_no_repository_and_no_error() {
        let tmp = tempfile::tempdir().unwrap();
        let plain = std::fs::canonicalize(tmp.path()).unwrap();

        let diff = diff_of(&plain).await;

        assert!(!diff.is_git_repo);
        assert_eq!(diff.root_dir, plain.display().to_string());
        assert!(diff.branch.is_none());
        assert!(diff.diff.is_empty());
        assert!(diff.stat.is_empty());
        assert!(diff.untracked.is_empty());
        assert!(!diff.truncated);
        assert!(diff.error.is_none(), "error: {:?}", diff.error);
    }

    #[tokio::test]
    async fn a_repository_without_commits_diffs_against_the_empty_tree() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("unborn");
        std::fs::create_dir_all(&root).unwrap();
        test_git(&root, &["init", "-q", "-b", "main"]);
        write(&root.join("a.txt"), "staged\n");
        test_git(&root, &["add", "a.txt"]);
        write(&root.join("a.txt"), "staged and edited\n");
        let root = std::fs::canonicalize(&root).unwrap();

        let diff = diff_of(&root).await;

        assert!(diff.is_git_repo);
        assert!(
            diff.error.is_none(),
            "an unborn HEAD is not an error: {:?}",
            diff.error
        );
        assert_eq!(diff.branch.as_deref(), Some("main"));
        assert!(
            diff.diff.contains("\n+staged and edited\n"),
            "patch: {}",
            diff.diff
        );
        assert!(diff.diff.contains("--- /dev/null"), "patch: {}", diff.diff);
        assert!(!diff.truncated);
    }

    #[tokio::test]
    async fn a_patch_over_the_cap_is_cut_on_a_line_boundary_and_flagged() {
        let tmp = tempfile::tempdir().unwrap();
        let root = repo(&tmp.path().join("project"));
        let mut huge = String::from("one\ntwo\n");
        for line in 0..120_000 {
            huge.push_str(&format!("line {line} of a deliberately large change set\n"));
        }
        write(&root.join("a.txt"), &huge);

        let diff = diff_of(&root).await;

        assert!(diff.truncated, "the patch must be flagged as truncated");
        assert!(
            diff.diff.len() <= MAX_PATCH_BYTES,
            "patch is {} bytes",
            diff.diff.len()
        );
        assert!(
            diff.diff.len() > MAX_PATCH_BYTES / 2,
            "the cap is used, not the line count: {} bytes",
            diff.diff.len()
        );
        assert!(
            diff.diff.ends_with('\n'),
            "the cut keeps whole lines ({} bytes)",
            diff.diff.len()
        );
        assert!(diff.diff.starts_with("diff --git a/a.txt b/a.txt"));
        assert!(diff.error.is_none(), "error: {:?}", diff.error);
    }

    #[tokio::test]
    async fn a_small_patch_cap_truncates_to_whole_lines() {
        let tmp = tempfile::tempdir().unwrap();
        let root = repo(&tmp.path().join("project"));
        let mut content = String::from("one\n");
        for line in 0..50 {
            content.push_str(&format!("changed line {line}\n"));
        }
        write(&root.join("a.txt"), &content);
        let root = std::fs::canonicalize(&root).unwrap();

        let limits = Limits {
            patch_bytes: 120,
            ..Limits::default()
        };
        let diff = collect("ws-1", &root, limits).await.unwrap();

        assert!(diff.truncated);
        assert!(diff.diff.len() <= 120);
        assert!(diff.diff.ends_with('\n'), "patch: {:?}", diff.diff);
    }

    #[test]
    fn non_utf8_paths_are_lossy_instead_of_fatal() {
        // A path the filesystem can hold but UTF-8 cannot; git prints the raw
        // bytes, and the response must still be a valid string.
        let raw = b"?? caf\xe9-\xff.txt\x00";
        let untracked = untracked_paths(raw, MAX_UNTRACKED);
        assert_eq!(untracked.len(), 1);
        assert!(
            untracked[0].contains('\u{fffd}'),
            "invalid bytes become U+FFFD: {:?}",
            untracked
        );
        assert!(untracked[0].ends_with(".txt"));

        let mut patch = Captured {
            bytes: b"diff --git a/x b/x\n+\xff\xfe\n".to_vec(),
            truncated: false,
        }
        .into_text();
        assert!(patch.contains('\u{fffd}'), "patch: {patch:?}");
        patch.push_str("still usable");
    }

    #[test]
    fn untracked_paths_skips_rename_sources_and_partial_records() {
        let raw = b"?? keep.txt\x00R  moved.txt\x00??decoy.txt\x00M  a.txt\x00?? partial";
        assert_eq!(
            untracked_paths(raw, MAX_UNTRACKED),
            vec!["keep.txt".to_string()]
        );

        let empty: &[u8] = b"";
        assert!(untracked_paths(empty, MAX_UNTRACKED).is_empty());

        let many = b"?? a\x00?? b\x00?? c\x00";
        assert_eq!(
            untracked_paths(many, 2),
            vec!["a".to_string(), "b".to_string()]
        );
    }

    /// A workspace, a session and a managed worktree for it, wired the way
    /// provisioning wire them.
    struct Fixture {
        _tmp: TempDir,
        db: Database,
        base_dir: PathBuf,
        workspace_id: String,
        root: PathBuf,
        checkout: PathBuf,
    }

    async fn fixture() -> Fixture {
        let tmp = tempfile::tempdir().unwrap();
        let root = repo(&tmp.path().join("project"));
        let base_dir = tmp.path().join("workspaces");
        std::fs::create_dir_all(&base_dir).unwrap();
        let db = Database::open(&tmp.path().join("test.db")).await.unwrap();
        let workspace = WorkspaceStore::with_read_pool(
            db.pool().clone(),
            db.read_pool().clone(),
            base_dir.clone(),
        )
        .workspaces()
        .create_at_path(root.to_str().unwrap(), Some("project"))
        .await
        .unwrap();

        let checkout = root.join(".git").join("ri-worktrees").join("s-1");
        std::fs::create_dir_all(checkout.parent().unwrap()).unwrap();
        test_git(
            &root,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "ri/session-s-1",
                checkout.to_str().unwrap(),
                "main",
            ],
        );
        let git_dir = test_git(&checkout, &["rev-parse", "--absolute-git-dir"]);

        sqlx::query("INSERT INTO sessions (id, workspace_id) VALUES (?, ?)")
            .bind("s-1")
            .bind(&workspace.id)
            .execute(db.pool())
            .await
            .unwrap();
        record_worktree(
            &db,
            "s-1",
            &root.to_string_lossy(),
            &root.join(".git").to_string_lossy(),
            &checkout.to_string_lossy(),
            &git_dir,
            "ri/session-s-1",
        )
        .await;

        Fixture {
            _tmp: tmp,
            db,
            base_dir,
            workspace_id: workspace.id,
            root,
            checkout,
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn record_worktree(
        db: &Database,
        session_id: &str,
        repo_dir: &str,
        common_dir: &str,
        checkout_dir: &str,
        git_dir: &str,
        branch: &str,
    ) {
        sqlx::query(
            "INSERT INTO session_worktrees (session_id, repo_dir, common_dir, checkout_dir, git_dir, branch, subdir)
             VALUES (?, ?, ?, ?, ?, ?, '')",
        )
        .bind(session_id)
        .bind(repo_dir)
        .bind(common_dir)
        .bind(checkout_dir)
        .bind(git_dir)
        .bind(branch)
        .execute(db.pool())
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn a_session_diff_reads_its_managed_worktree() {
        let fixture = fixture().await;
        write(
            &fixture.root.join("b.txt"),
            "alpha\nbeta changed in the parent\n",
        );
        write(
            &fixture.checkout.join("a.txt"),
            "one\ntwo changed in the worktree\n",
        );

        let session = workspace_diff(
            &fixture.db,
            &fixture.base_dir,
            &fixture.workspace_id,
            Some("s-1"),
        )
        .await
        .unwrap();
        assert_eq!(session.branch.as_deref(), Some("ri/session-s-1"));
        assert_eq!(
            session.root_dir,
            std::fs::canonicalize(&fixture.checkout)
                .unwrap()
                .display()
                .to_string()
        );
        assert!(
            session.diff.contains("+two changed in the worktree"),
            "the session diff follows the agent's checkout: {}",
            session.diff
        );
        assert!(
            !session.diff.contains("parent"),
            "the parent checkout's own edits stay out: {}",
            session.diff
        );

        let workspace = workspace_diff(&fixture.db, &fixture.base_dir, &fixture.workspace_id, None)
            .await
            .unwrap();
        assert_eq!(workspace.branch.as_deref(), Some("main"));
        assert!(
            workspace.diff.contains("+beta changed in the parent"),
            "a workspace diff ignores session worktrees: {}",
            workspace.diff
        );
        assert!(!workspace.diff.contains("worktree"));
    }

    #[tokio::test]
    async fn a_recorded_checkout_outside_the_worktree_store_is_ignored() {
        let fixture = fixture().await;
        let elsewhere = repo(&fixture._tmp.path().join("elsewhere"));
        write(&elsewhere.join("a.txt"), "one\ntwo changed elsewhere\n");
        sqlx::query("INSERT INTO sessions (id, workspace_id) VALUES (?, ?)")
            .bind("s-2")
            .bind(&fixture.workspace_id)
            .execute(fixture.db.pool())
            .await
            .unwrap();
        // Point the recorded checkout at an unrelated repository whose own
        // `common_dir` does not contain it: the guard must refuse it.
        record_worktree(
            &fixture.db,
            "s-2",
            &fixture.root.to_string_lossy(),
            &elsewhere.join(".git").to_string_lossy(),
            &elsewhere.to_string_lossy(),
            &elsewhere.join(".git").to_string_lossy(),
            "main",
        )
        .await;

        let diff = workspace_diff(
            &fixture.db,
            &fixture.base_dir,
            &fixture.workspace_id,
            Some("s-2"),
        )
        .await
        .unwrap();

        assert_eq!(diff.root_dir, fixture.root.display().to_string());
        assert!(
            !diff.diff.contains("elsewhere"),
            "an unmanaged checkout is never diffed: {}",
            diff.diff
        );
    }

    #[tokio::test]
    async fn an_unknown_workspace_fails_the_envelope() {
        let tmp = tempfile::tempdir().unwrap();
        let base_dir = tmp.path().join("workspaces");
        std::fs::create_dir_all(&base_dir).unwrap();
        let db = Database::open(&tmp.path().join("test.db")).await.unwrap();

        let error = workspace_diff(&db, &base_dir, "no-such-workspace", None)
            .await
            .unwrap_err();
        assert!(
            error.contains("workspace root is unavailable"),
            "unexpected error: {error}"
        );
    }
}
