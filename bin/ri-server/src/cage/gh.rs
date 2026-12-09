use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

pub const TOKEN_FILE: &str = "gh-token";

pub const CONFIG_DIR: &str = "gh-config";

const WELL_KNOWN_GH: [&str; 3] = ["/opt/homebrew/bin/gh", "/usr/local/bin/gh", "/usr/bin/gh"];

const LIFT_TIMEOUT: Duration = Duration::from_secs(5);

pub fn session_token_path(scratch: &Path) -> PathBuf {
    scratch.join(TOKEN_FILE)
}

pub fn session_config_dir(scratch: &Path) -> PathBuf {
    scratch.join(CONFIG_DIR)
}

pub fn config_exposes_token(hosts_yml: &str) -> bool {
    let mut in_github = false;
    for line in hosts_yml.lines() {
        if !line.starts_with([' ', '\t']) {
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
        log::warn!(
            "could not stage the host gh login at {}: {error}",
            staged.display()
        );
        return None;
    }
    if let Err(error) = write_session_config(scratch, config_dir, &token) {
        log::warn!(
            "could not stage a session gh config at {}: {error}",
            session_config_dir(scratch).display()
        );
    }
    Some(staged)
}

fn is_staged(path: &Path) -> bool {
    std::fs::symlink_metadata(path)
        .map(|meta| meta.is_file() && meta.len() > 0)
        .unwrap_or(false)
}

fn read_hosts_yml(config_dir: &Path) -> Option<String> {
    std::fs::read_to_string(config_dir.join("hosts.yml")).ok()
}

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

fn write_private(path: &Path, token: &str) -> std::io::Result<()> {
    publish(&staging_path(path), path, token)
}

fn staging_path(path: &Path) -> PathBuf {
    static SEQUENCE: AtomicU64 = AtomicU64::new(0);
    let sequence = SEQUENCE.fetch_add(1, Ordering::Relaxed);
    path.with_file_name(format!(
        "{TOKEN_FILE}.{}.{sequence}.new",
        std::process::id()
    ))
}

fn publish(staging: &Path, path: &Path, token: &str) -> std::io::Result<()> {
    use std::io::Write as _;
    use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(staging)?;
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

        std::os::unix::fs::symlink(&outside, &staged).unwrap();
        assert_eq!(
            ensure_session_token_with(&scratch, &config, || Some("gho_fixture".into())),
            Some(staged.clone())
        );
        assert_eq!(std::fs::read_to_string(&outside).unwrap(), "precious");
        assert!(std::fs::symlink_metadata(&staged).unwrap().is_file());
        assert_eq!(std::fs::read_to_string(&staged).unwrap(), "gho_fixture\n");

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

        assert_eq!(
            find_gh(std::slice::from_ref(&on_path), &[well_known.as_str()]),
            Some(PathBuf::from(&well_known))
        );

        std::fs::write(on_path.join("gh"), "not executable").unwrap();
        assert_eq!(
            find_gh(std::slice::from_ref(&on_path), &[well_known.as_str()]),
            Some(PathBuf::from(&well_known))
        );

        let on_path_gh = on_path.join("gh");
        executable(&on_path_gh, "#!/bin/sh\nexit 0\n");
        assert_eq!(
            find_gh(&[on_path], &[well_known.as_str()]),
            Some(on_path_gh)
        );
    }
}
