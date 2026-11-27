//! The host GitHub CLI login, staged for caged tools.
//!
//! The cage shares the server user's gh config directory read-only, which is
//! enough wherever `gh` writes the login's token into that directory's
//! `hosts.yml`. macOS stores the login in the login keychain instead and leaves
//! only the account metadata in the file — and the cage denies
//! `Library/Keychains` — so there every caged GitHub operation failed as
//! unauthenticated while the host login was valid.
//!
//! When the shared config exposes no token, the server asks the host `gh` for
//! the active login's token and stages it as a private file inside the session
//! scratch, which the cage already owns and exports as `GH_TOKEN`. Only that
//! one token crosses: the keychain, the host SSH keys and the rest of the host
//! config stay unreachable, and the agent cannot modify the host login because
//! it only ever reads a session-scoped copy.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

/// The staged token inside the session scratch directory.
pub const TOKEN_FILE: &str = "gh-token";

/// The session-owned gh config directory, used instead of the shared one when
/// the host login had to be staged. Its presence is the signal to the caged
/// environment: a session that staged nothing keeps reading the shared config.
pub const CONFIG_DIR: &str = "gh-config";

/// Install locations tried after `PATH`, so the lookup also works when the
/// server is launched from a desktop GUI with a minimal environment.
const WELL_KNOWN_GH: [&str; 3] = ["/opt/homebrew/bin/gh", "/usr/local/bin/gh", "/usr/bin/gh"];

/// How long the host `gh` may take to report its token. Reading a keychain item
/// or a file answers in milliseconds; the bound exists because an item whose ACL
/// does not name the invoked binary can open an interactive prompt, and a caged
/// command must never wait on one. A lift that runs out of time is retried by
/// the next command, so approving a prompt still takes effect.
const LIFT_TIMEOUT: Duration = Duration::from_secs(5);

/// Where a session's staged token lives.
pub fn session_token_path(scratch: &Path) -> PathBuf {
    scratch.join(TOKEN_FILE)
}

/// Where a session's own gh config lives, when one was staged.
pub fn session_config_dir(scratch: &Path) -> PathBuf {
    scratch.join(CONFIG_DIR)
}

/// Does the shared config already expose a github.com token to caged tools?
///
/// Only `github.com` counts. The staged variable is `GH_TOKEN`, which applies to
/// that host, and the caged credential helper is scoped to it as well — a token
/// belonging to another host must not stand in for it. `gh` writes the token
/// under the host entry (`oauth_token:`) or, in newer versions, under
/// `users.<login>.oauth_token:`; an empty value is not a token.
pub fn config_exposes_token(hosts_yml: &str) -> bool {
    let mut in_github = false;
    for line in hosts_yml.lines() {
        if !line.starts_with([' ', '\t']) {
            // A new top-level entry: only this host's block is inspected.
            in_github = line.trim() == "github.com:";
            continue;
        }
        if in_github
            && line
                .trim()
                .strip_prefix("oauth_token:")
                .is_some_and(|value| !value.trim().trim_matches(['"', '\'']).is_empty())
        {
            return true;
        }
    }
    false
}

/// The host `gh` binary: `PATH` first, then the usual install locations.
pub fn gh_binary() -> Option<PathBuf> {
    let path_dirs: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|path| std::env::split_paths(&path).collect())
        .unwrap_or_default();
    find_gh(&path_dirs, &WELL_KNOWN_GH)
}

fn find_gh(path_dirs: &[PathBuf], well_known: &[&str]) -> Option<PathBuf> {
    path_dirs
        .iter()
        .map(|dir| dir.join("gh"))
        .chain(well_known.iter().map(PathBuf::from))
        .find(|candidate| is_executable(candidate))
}

fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path)
        .map(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
        .unwrap_or(false)
}

/// Ask the host `gh` for the login recorded in `config_dir`.
///
/// `gh` reads whichever backend holds the login — the config file or, on
/// macOS, the login keychain — so this is the one lookup that behaves the same
/// on every platform. Going through the binary is also what keeps a keychain
/// read from prompting: the item's ACL names `gh`, not the server.
///
/// The lookup is pinned to the config directory the cage shares and ignores
/// ambient `GH_TOKEN`/`GITHUB_TOKEN`, so the token always describes that login
/// rather than whatever the server process happens to carry.
pub fn login_token(gh: &Path, config_dir: &Path) -> Option<String> {
    login_token_within(gh, config_dir, LIFT_TIMEOUT)
}

fn login_token_within(gh: &Path, config_dir: &Path, timeout: Duration) -> Option<String> {
    let mut child = std::process::Command::new(gh)
        .args(["auth", "token"])
        .env("GH_CONFIG_DIR", config_dir)
        .env_remove("GH_TOKEN")
        .env_remove("GITHUB_TOKEN")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .ok()?;
    // Drain stdout on its own thread: a child that blocks on a prompt must not
    // block the reader, and the wait below is bounded.
    let stdout = child.stdout.take()?;
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut buffer = String::new();
        let mut reader = std::io::BufReader::new(stdout);
        let _ = std::io::Read::read_to_string(&mut reader, &mut buffer);
        let _ = sender.send(buffer);
    });
    let output = match receiver.recv_timeout(timeout) {
        Ok(output) => output,
        Err(_) => {
            let _ = child.kill();
            let _ = child.wait();
            log::warn!("host gh did not report a login within {timeout:?}");
            return None;
        }
    };
    let status = child.wait().ok()?;
    if !status.success() {
        return None;
    }
    let token = output.trim();
    (!token.is_empty()).then(|| token.to_string())
}

/// Stage the host login for one session.
///
/// Returns the staged token path when the cage must export `GH_TOKEN` for this
/// session, or `None` when the shared config already authenticates caged
/// tools. A host without `gh`, or without a login, stages nothing: caged
/// commands keep running exactly as before, unauthenticated.
pub fn ensure_session_token(scratch: &Path, config_dir: &Path) -> Option<PathBuf> {
    ensure_session_token_with(scratch, config_dir, || {
        gh_binary().and_then(|gh| login_token(&gh, config_dir))
    })
}

fn ensure_session_token_with<F>(scratch: &Path, config_dir: &Path, lift: F) -> Option<PathBuf>
where
    F: FnOnce() -> Option<String>,
{
    let staged = session_token_path(scratch);
    if is_staged(&staged) {
        return Some(staged);
    }
    if read_hosts_yml(config_dir).is_some_and(|yml| config_exposes_token(&yml)) {
        return None;
    }
    let token = lift()?;
    if let Err(error) = write_private(&staged, &token) {
        // The login exists but the cage cannot use it; say so rather than
        // leaving an unexplained unauthenticated session.
        log::warn!(
            "could not stage the host gh login at {}: {error}",
            staged.display()
        );
        return None;
    }
    if let Err(error) = write_session_config(scratch, config_dir, &token) {
        // `GH_TOKEN` alone still authenticates `gh`; only the single-account
        // config is missing, so this is not fatal.
        log::warn!(
            "could not stage a session gh config at {}: {error}",
            session_config_dir(scratch).display()
        );
    }
    Some(staged)
}

fn is_staged(path: &Path) -> bool {
    // Never follow a symlink: the session scratch is agent-writable, so a
    // planted link is not a staged login.
    std::fs::symlink_metadata(path)
        .map(|meta| meta.is_file() && meta.len() > 0)
        .unwrap_or(false)
}

fn read_hosts_yml(config_dir: &Path) -> Option<String> {
    std::fs::read_to_string(config_dir.join("hosts.yml")).ok()
}

/// The `user:` recorded for github.com in the shared config, when there is one.
/// Copied into the staged config so `gh auth status` names the account instead
/// of reporting an anonymous login.
fn host_user(hosts_yml: &str) -> Option<&str> {
    let mut in_github = false;
    for line in hosts_yml.lines() {
        if !line.starts_with([' ', '\t']) {
            in_github = line.trim() == "github.com:";
            continue;
        }
        if in_github {
            if let Some(value) = line.trim().strip_prefix("user:") {
                let value = value.trim().trim_matches(['"', '\'']);
                if !value.is_empty() {
                    return Some(value);
                }
            }
        }
    }
    None
}

/// Write the session-owned gh config that authenticates caged tools.
///
/// The shared config on a keychain-backed host names the account but carries no
/// token, so a caged `gh` that reads it probes the login keychain — which the
/// cage denies — and reports the login as invalid even when `GH_TOKEN` works.
/// A session config with the token in `hosts.yml` makes the login a normal
/// file-backed one: `gh auth status` succeeds and names a single account, and
/// nothing touches the keychain. The host's non-secret preferences (aliases,
/// pager, editor) are carried over; its `git_protocol` is not, because the cage
/// holds no SSH keys and must clone over HTTPS.
fn write_session_config(
    scratch: &Path,
    config_dir: &Path,
    token: &str,
) -> std::io::Result<PathBuf> {
    let dir = session_config_dir(scratch);
    std::fs::create_dir_all(&dir)?;
    if let Ok(prefs) = std::fs::read(config_dir.join("config.yml")) {
        std::fs::write(dir.join("config.yml"), prefs)?;
    }
    let hosts = read_hosts_yml(config_dir);
    let user = hosts.as_deref().and_then(host_user);
    let mut body = String::from("github.com:\n");
    if let Some(user) = user {
        body.push_str(&format!("    user: {user}\n"));
    }
    body.push_str(&format!(
        "    oauth_token: {token}\n    git_protocol: https"
    ));
    write_private(&dir.join("hosts.yml"), &body)?;
    Ok(dir)
}

/// Write a session-private file: only the session user can read it, and it is
/// published atomically.
///
/// Written aside and renamed into place, so a failed write cannot leave a
/// partial token that the cage would export for the rest of the session, and so
/// concurrent commands on one session (the macOS backend has no per-session
/// serialization) publish one complete token instead of racing.
fn write_private(path: &Path, token: &str) -> std::io::Result<()> {
    publish(&staging_path(path), path, token)
}

/// A staging name no other writer can pick.
///
/// The name is per process and per call, and [`publish`] creates it with
/// `create_new`: a planted symlink or a concurrent writer's file is refused
/// rather than written through or removed, which is what made a shared
/// `gh-token.new` unsafe — one writer's cleanup could unlink another's
/// half-written file and leave the session with no login at all.
fn staging_path(path: &Path) -> PathBuf {
    static SEQUENCE: AtomicU64 = AtomicU64::new(0);
    let sequence = SEQUENCE.fetch_add(1, Ordering::Relaxed);
    path.with_file_name(format!(
        "{TOKEN_FILE}.{}.{sequence}.new",
        std::process::id()
    ))
}

/// Create the staging file, write the token, and move it onto `path`.
///
/// `create_new` refuses a path that already exists, so a planted file or
/// symlink is left exactly as it was — and only a file this call created is
/// ever cleaned up if the write fails.
fn publish(staging: &Path, path: &Path, token: &str) -> std::io::Result<()> {
    use std::io::Write as _;
    use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(staging)?;
    // The file exists and is ours now: from here a failure is cleaned up.
    let written = writeln!(file, "{token}")
        .and_then(|()| file.sync_all())
        .and_then(|()| std::fs::set_permissions(staging, std::fs::Permissions::from_mode(0o600)));
    drop(file);
    if let Err(error) = written {
        let _ = std::fs::remove_file(staging);
        return Err(error);
    }
    std::fs::rename(staging, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch_dir(root: &Path) -> PathBuf {
        let scratch = root.join("scratch");
        std::fs::create_dir_all(&scratch).unwrap();
        scratch
    }

    fn config_dir(root: &Path, hosts_yml: Option<&str>) -> PathBuf {
        let config = root.join("gh config");
        std::fs::create_dir_all(&config).unwrap();
        if let Some(body) = hosts_yml {
            std::fs::write(config.join("hosts.yml"), body).unwrap();
        }
        config
    }

    fn executable(path: &Path, body: &str) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::write(path, body).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[test]
    fn config_exposes_token_is_scoped_to_github_com() {
        let cases: &[(&str, bool)] = &[
            ("", false),
            // The macOS keyring layout: metadata only, no token anywhere.
            (
                "github.com:\n    user: octocat\n    git_protocol: ssh\n    users:\n        octocat:\n",
                false,
            ),
            ("github.com:\n    oauth_token: gho_fixture\n    user: octocat\n", true),
            (
                "github.com:\n    user: octocat\n    users:\n        octocat:\n            oauth_token: gho_fixture\n",
                true,
            ),
            ("github.com:\n    oauth_token: \"\"\n", false),
            ("github.com:\n    oauth_token: ''\n", false),
            ("github.com:\n    oauth_token:\n", false),
            ("# oauth_token: gho_commented\n", false),
            ("github.com:\n    user: octocat\n    oauth_token: gho_fixture\n", true),
            // Another host's token is not a github.com token: `GH_TOKEN` and
            // the caged credential helper are both scoped to github.com.
            ("github.example.com:\n    oauth_token: gho_enterprise\n", false),
            (
                "github.example.com:\n    oauth_token: gho_enterprise\ngithub.com:\n    user: octocat\n",
                false,
            ),
            (
                "github.com:\n    user: octocat\ngithub.example.com:\n    oauth_token: gho_enterprise\n",
                false,
            ),
            ("    oauth_token: gho_orphaned\n", false),
        ];
        for (body, expected) in cases {
            assert_eq!(config_exposes_token(body), *expected, "body={body:?}");
        }
    }

    #[test]
    fn staging_lifts_the_token_when_the_config_exposes_none() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let scratch = scratch_dir(tmp.path());
        let config = config_dir(
            tmp.path(),
            Some("github.com:\n    user: octocat\n    git_protocol: ssh\n"),
        );

        std::fs::write(
            config.join("config.yml"),
            "aliases:\n    co: pr checkout\nversion: \"1\"\n",
        )
        .unwrap();

        let staged = ensure_session_token_with(&scratch, &config, || Some("gho_fixture".into()))
            .expect("a keychain-backed login must be staged");
        assert_eq!(staged, session_token_path(&scratch));
        assert_eq!(std::fs::read_to_string(&staged).unwrap(), "gho_fixture\n");
        let mode = std::fs::metadata(&staged).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "the staged token must be private");

        // The session config makes the login a file-backed one, so a caged
        // `gh auth status` names one account instead of probing the keychain
        // the cage denies.
        let session_config = session_config_dir(&scratch);
        let hosts = std::fs::read_to_string(session_config.join("hosts.yml")).unwrap();
        assert_eq!(
            hosts,
            "github.com:\n    user: octocat\n    oauth_token: gho_fixture\n    git_protocol: https\n"
        );
        let hosts_mode = std::fs::metadata(session_config.join("hosts.yml"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(hosts_mode, 0o600, "the staged config must be private");
        assert_eq!(
            std::fs::read_to_string(session_config.join("config.yml")).unwrap(),
            "aliases:\n    co: pr checkout\nversion: \"1\"\n",
            "the host's non-secret preferences carry over"
        );

        // Idempotent: a second provisioning reuses the file and never lifts.
        let again = ensure_session_token_with(&scratch, &config, || panic!("must not lift twice"))
            .expect("the staged token stays available for the session");
        assert_eq!(again, staged);
        assert!(
            !scratch.join(format!("{TOKEN_FILE}.new")).exists(),
            "the staging file must be renamed into place"
        );
    }

    #[test]
    fn staging_keeps_the_shared_config_when_it_already_exposes_a_token() {
        let tmp = tempfile::tempdir().unwrap();
        let scratch = scratch_dir(tmp.path());
        let config = config_dir(
            tmp.path(),
            Some("github.com:\n    oauth_token: gho_shared\n    user: octocat\n"),
        );

        assert!(
            ensure_session_token_with(&scratch, &config, || panic!("must not lift")).is_none(),
            "a file-backed login needs no staging"
        );
        assert!(!session_token_path(&scratch).exists());
        assert!(
            !session_config_dir(&scratch).exists(),
            "the shared config stays in use when it already carries the login"
        );
    }

    #[test]
    fn host_user_is_read_only_from_the_github_block() {
        let cases: &[(&str, Option<&str>)] = &[
            ("", None),
            ("github.com:\n    user: octocat\n", Some("octocat")),
            ("github.com:\n    user: \"octocat\"\n", Some("octocat")),
            ("github.com:\n    user:\n", None),
            ("github.example.com:\n    user: someone\n", None),
            (
                "github.com:\n    git_protocol: ssh\n    users:\n        octocat:\n",
                None,
            ),
        ];
        for (body, expected) in cases {
            assert_eq!(host_user(body), *expected, "body={body:?}");
        }
    }

    #[test]
    fn staging_without_a_host_login_stages_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        let scratch = scratch_dir(tmp.path());
        let config = config_dir(tmp.path(), None);

        assert!(ensure_session_token_with(&scratch, &config, || None).is_none());
        assert!(!session_token_path(&scratch).exists());
    }

    #[test]
    fn staging_never_writes_through_a_path_the_session_planted() {
        let tmp = tempfile::tempdir().unwrap();
        let scratch = scratch_dir(tmp.path());
        let config = config_dir(tmp.path(), None);
        let outside = tmp.path().join("outside");
        std::fs::write(&outside, "precious").unwrap();
        let staged = session_token_path(&scratch);

        // A link at the final path must not be followed, and must not count as
        // a staged login either.
        std::os::unix::fs::symlink(&outside, &staged).unwrap();
        assert_eq!(
            ensure_session_token_with(&scratch, &config, || Some("gho_fixture".into())),
            Some(staged.clone())
        );
        assert_eq!(std::fs::read_to_string(&outside).unwrap(), "precious");
        assert!(std::fs::symlink_metadata(&staged).unwrap().is_file());
        assert_eq!(std::fs::read_to_string(&staged).unwrap(), "gho_fixture\n");

        // A link at a staging path is refused outright: the write is created
        // with `create_new`, so nothing is followed and nothing is removed.
        std::fs::remove_file(&staged).unwrap();
        let planted = scratch.join("gh-token.1.1.new");
        std::os::unix::fs::symlink(&outside, &planted).unwrap();
        assert!(publish(&planted, &staged, "gho_second").is_err());
        assert_eq!(std::fs::read_to_string(&outside).unwrap(), "precious");
        assert!(
            std::fs::symlink_metadata(&planted).unwrap().is_symlink(),
            "the planted path must be left alone, not consumed"
        );
        assert!(!staged.exists(), "nothing is published on a refused write");
    }

    #[test]
    fn login_token_reads_the_host_gh_output_and_rejects_failures() {
        let tmp = tempfile::tempdir().unwrap();
        let config = config_dir(tmp.path(), None);
        let good = tmp.path().join("good-gh");
        executable(
            &good,
            "#!/bin/sh\n[ \"$1 $2\" = 'auth token' ] || exit 9\nprintf 'gho_fixture\\n'\n",
        );
        let failing = tmp.path().join("failing-gh");
        executable(&failing, "#!/bin/sh\nexit 1\n");
        let silent = tmp.path().join("silent-gh");
        executable(&silent, "#!/bin/sh\nprintf '\\n'\n");

        // Check output and exit status with room for scheduling on a busy
        // runner. The short-deadline contract has its own test below.
        let timeout = Duration::from_secs(30);
        assert_eq!(
            login_token_within(&good, &config, timeout).as_deref(),
            Some("gho_fixture")
        );
        assert_eq!(login_token_within(&failing, &config, timeout), None);
        assert_eq!(
            login_token_within(&silent, &config, timeout),
            None,
            "an empty token is not a login"
        );
    }

    /// A `gh` that opens an interactive prompt (a keychain item whose ACL does
    /// not name the invoked binary) must not hold the caged command: the lift
    /// is bounded, and the next command retries it.
    #[test]
    fn login_token_gives_up_on_a_gh_that_would_prompt() {
        let tmp = tempfile::tempdir().unwrap();
        let config = config_dir(tmp.path(), None);
        let waiter = tmp.path().join("waiting-gh");
        executable(&waiter, "#!/bin/sh\nsleep 30\nprintf 'gho_late\\n'\n");

        let started = std::time::Instant::now();
        assert_eq!(
            login_token_within(&waiter, &config, Duration::from_millis(300)),
            None
        );
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "the lift must return at its deadline, not when gh finally answers"
        );
    }

    /// The staged path is reached by concurrent caged commands on a backend
    /// without per-session serialization (the macOS Seatbelt runner). Whatever
    /// the interleaving, the session must end up with one complete token.
    #[test]
    fn concurrent_staging_publishes_one_complete_token() {
        let tmp = tempfile::tempdir().unwrap();
        let scratch = scratch_dir(tmp.path());
        let config = config_dir(tmp.path(), None);
        let tokens: Vec<String> = (0..8).map(|n| format!("gho_concurrent_{n}")).collect();

        std::thread::scope(|scope| {
            for token in &tokens {
                scope.spawn(|| {
                    let _ = ensure_session_token_with(&scratch, &config, || Some(token.clone()));
                });
            }
        });

        let staged = session_token_path(&scratch);
        let content = std::fs::read_to_string(&staged).unwrap();
        let written = content.trim_end_matches('\n');
        assert!(
            tokens.iter().any(|token| token == written),
            "the staged login must be one of the complete tokens, got {content:?}"
        );
        assert!(std::fs::symlink_metadata(&staged).unwrap().is_file());
    }

    #[test]
    fn find_gh_prefers_path_then_the_well_known_install_locations() {
        let tmp = tempfile::tempdir().unwrap();
        let on_path = tmp.path().join("path-bin");
        std::fs::create_dir_all(&on_path).unwrap();
        let well_known_dir = tmp.path().join("brew-bin");
        std::fs::create_dir_all(&well_known_dir).unwrap();
        let well_known = well_known_dir.join("gh");
        executable(&well_known, "#!/bin/sh\nexit 0\n");
        let well_known = well_known.to_string_lossy().into_owned();

        // Only the well-known location exists.
        assert_eq!(
            find_gh(std::slice::from_ref(&on_path), &[well_known.as_str()]),
            Some(PathBuf::from(&well_known))
        );

        // A non-executable file named gh does not count.
        std::fs::write(on_path.join("gh"), "not executable").unwrap();
        assert_eq!(
            find_gh(std::slice::from_ref(&on_path), &[well_known.as_str()]),
            Some(PathBuf::from(&well_known))
        );

        // PATH wins when it has an executable gh.
        let on_path_gh = on_path.join("gh");
        executable(&on_path_gh, "#!/bin/sh\nexit 0\n");
        assert_eq!(
            find_gh(&[on_path], &[well_known.as_str()]),
            Some(on_path_gh)
        );
    }
}
