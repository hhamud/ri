use super::{
    compile_guarded_host_profile, compile_profile_with_localhost, compile_worker_profile,
};
use crate::policy::schema::SessionPolicyDoc;
use crate::protocol::Response;
use anyhow::{Context, Result};
use std::{
    os::unix::process::CommandExt,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::io::{AsyncRead, AsyncReadExt};

use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex},
};

const SANDBOX_EXEC: &str = "/usr/bin/sandbox-exec";
const OUTPUT_LIMIT: usize = 64 * 1024 * 1024;

/// Probe actual kernel sandbox activation, not just the presence of the binary.
pub fn available() -> bool {
    let profile = "(version 1)(deny default)(allow file-read* (literal \"/\") (subpath \"/bin\") (subpath \"/usr\") (subpath \"/System\"))(allow file-map-executable process-exec (subpath \"/bin\") (subpath \"/usr\") (subpath \"/System\"))";
    let Ok(mut child) = std::process::Command::new(SANDBOX_EXEC)
        .args(["-p", profile, "/usr/bin/true"])
        .env_clear()
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    else {
        return false;
    };
    let deadline = std::time::Instant::now() + Duration::from_secs(1);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) if std::time::Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(10))
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return false;
            }
        }
    }
}

#[derive(Clone)]
struct CachedProfile {
    fingerprint: String,
    profile: String,
}

#[derive(Clone, Default)]
pub struct Runner {
    jobs: Arc<Mutex<HashMap<String, HashSet<i32>>>>,
    profile_cache: Arc<Mutex<HashMap<String, CachedProfile>>>,
}

pub struct ProcessGroup {
    pid: i32,
    session: String,
    jobs: Arc<Mutex<HashMap<String, HashSet<i32>>>>,
}
impl Drop for ProcessGroup {
    fn drop(&mut self) {
        // Every launched job has its own group. Never signal the caller's group.
        if self.pid > 0 {
            unsafe {
                libc::kill(-self.pid, libc::SIGKILL);
            }
        }
        if let Ok(mut jobs) = self.jobs.lock() {
            if let Some(groups) = jobs.get_mut(&self.session) {
                groups.remove(&self.pid);
                if groups.is_empty() {
                    jobs.remove(&self.session);
                }
            }
        }
    }
}

/// Long-lived caged worker process owned by a session; dropping it kills its
/// entire process group cleanly.
pub struct ManagedWorkerProcess {
    pub child: tokio::process::Child,
    pub stdin: Option<tokio::process::ChildStdin>,
    pub stdout: Option<tokio::process::ChildStdout>,
    pub stderr: Option<tokio::process::ChildStderr>,
    _group: ProcessGroup,
}

async fn capture(mut reader: impl AsyncRead + Unpin) -> std::io::Result<String> {
    let mut output = Vec::new();
    let mut chunk = [0u8; 8192];
    let mut truncated = false;
    loop {
        let n = reader.read(&mut chunk).await?;
        if n == 0 {
            break;
        }
        let keep = n.min(OUTPUT_LIMIT.saturating_sub(output.len()));
        output.extend_from_slice(&chunk[..keep]);
        truncated |= keep < n;
    }
    let mut text = String::from_utf8_lossy(&output).into_owned();
    if truncated {
        text.push_str("\n[ri-cage] output exceeded 64 MiB safety limit\n");
    }
    Ok(text)
}

fn policy_fingerprint(policy: &SessionPolicyDoc, allow_localhost: bool) -> Result<String> {
    let mut fp = serde_json::to_string(policy).context("serialize macOS policy fingerprint")?;
    fp.push(if allow_localhost { '1' } else { '0' });
    Ok(fp)
}

/// The profile is compiled before launch and is inherited by child processes.
/// There is no unrestricted fallback if compilation or sandbox activation fails.
impl Runner {
    /// Drop cached compiled profile + alias validation state for `session` so
    /// the next invocation recompiles and re-validates.
    pub fn invalidate_session(&self, session: &str) {
        if let Ok(mut cache) = self.profile_cache.lock() {
            cache.remove(session);
        }
    }

    pub fn kill_session(&self, session: &str) {
        self.invalidate_session(session);
        // Recover the registry for cleanup even if another task panicked.
        // New execution still rejects a poisoned registry.
        let mut jobs = self
            .jobs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(groups) = jobs.remove(session) {
            for pid in groups {
                if pid > 0 {
                    unsafe {
                        libc::kill(-pid, libc::SIGKILL);
                    }
                }
            }
        }
    }

    /// Return a compiled Seatbelt profile for `(session, policy, allow_localhost)`,
    /// reusing the cached profile and skipping the expensive recursive hard-link
    /// walk whenever the session's policy has not changed.
    async fn resolve_profile(
        &self,
        session: &str,
        policy: &SessionPolicyDoc,
        allow_localhost: bool,
    ) -> Result<String> {
        let fingerprint = policy_fingerprint(policy, allow_localhost)?;
        if let Ok(cache) = self.profile_cache.lock() {
            if let Some(entry) = cache.get(session) {
                if entry.fingerprint == fingerprint {
                    return Ok(entry.profile.clone());
                }
            }
        }
        let profile = compile_profile_with_localhost(policy, allow_localhost)?;
        let alias_policy = policy.clone();
        tokio::task::spawn_blocking(move || super::aliases::validate(&alias_policy))
            .await
            .context("macOS alias-check task failed")??;
        if let Ok(mut cache) = self.profile_cache.lock() {
            cache.insert(
                session.to_string(),
                CachedProfile {
                    fingerprint,
                    profile: profile.clone(),
                },
            );
        }
        Ok(profile)
    }

    async fn spawn_managed(
        &self,
        session: &str,
        mut cmd: tokio::process::Command,
        timeout: u64,
        launch_ctx: &str,
    ) -> Result<Response> {
        cmd.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        cmd.as_std_mut().process_group(0);
        let (mut child, group) = {
            // Registration and launch share the lock so kill_session cannot miss
            // a job launched concurrently with deprovisioning.
            let mut jobs = self
                .jobs
                .lock()
                .map_err(|_| anyhow::anyhow!("macOS job registry poisoned"))?;
            let child = cmd.spawn().with_context(|| launch_ctx.to_string())?;
            let pid = child.id().context("macOS child process has no pid")? as i32;
            jobs.entry(session.into()).or_default().insert(pid);
            let group = ProcessGroup {
                pid,
                session: session.into(),
                jobs: self.jobs.clone(),
            };
            (child, group)
        };
        let stdout = child.stdout.take().context("capture child stdout")?;
        let stderr = child.stderr.take().context("capture child stderr")?;
        let result = tokio::time::timeout(Duration::from_secs(timeout), async {
            tokio::try_join!(child.wait(), capture(stdout), capture(stderr))
        })
        .await;
        match result {
            Ok(result) => {
                let (status, stdout, stderr) = result.context("wait for macOS command")?;
                drop(group);
                Ok(Response::Spawn {
                    exit_code: status.code(),
                    stdout,
                    stderr,
                    killed: false,
                })
            }
            Err(_) => {
                drop(group);
                let _ = child.kill().await;
                let _ = child.wait().await;
                Ok(Response::Spawn {
                    exit_code: None,
                    stdout: String::new(),
                    stderr: format!(
                        "[ri-cage] macOS job timed out after {timeout}s; process group killed"
                    ),
                    killed: true,
                })
            }
        }
    }

    fn spawn_worker_managed(
        &self,
        session: &str,
        mut cmd: tokio::process::Command,
        launch_ctx: &str,
    ) -> Result<ManagedWorkerProcess> {
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        cmd.as_std_mut().process_group(0);
        let (mut child, group) = {
            let mut jobs = self
                .jobs
                .lock()
                .map_err(|_| anyhow::anyhow!("macOS job registry poisoned"))?;
            let child = cmd.spawn().with_context(|| launch_ctx.to_string())?;
            let pid = child.id().context("macOS worker process has no pid")? as i32;
            jobs.entry(session.into()).or_default().insert(pid);
            let group = ProcessGroup {
                pid,
                session: session.into(),
                jobs: self.jobs.clone(),
            };
            (child, group)
        };
        let stdin = child.stdin.take().context("capture worker stdin")?;
        let stdout = child.stdout.take().context("capture worker stdout")?;
        let stderr = child.stderr.take().context("capture worker stderr")?;
        Ok(ManagedWorkerProcess {
            child,
            stdin: Some(stdin),
            stdout: Some(stdout),
            stderr: Some(stderr),
            _group: group,
        })
    }

    pub async fn run(
        &self,
        session: &str,
        policy: &SessionPolicyDoc,
        cwd: &Path,
        scratch: &Path,
        command: &str,
        timeout: u64,
    ) -> Result<Response> {
        self.run_with_localhost(session, policy, false, cwd, scratch, command, timeout)
            .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn run_with_localhost(
        &self,
        session: &str,
        policy: &SessionPolicyDoc,
        allow_localhost: bool,
        cwd: &Path,
        scratch: &Path,
        command: &str,
        timeout: u64,
    ) -> Result<Response> {
        anyhow::ensure!(timeout > 0, "macOS command timeout must be positive");
        let profile = self
            .resolve_profile(session, policy, allow_localhost)
            .await?;
        let cwd = std::fs::canonicalize(cwd).context("resolve macOS working directory")?;
        let scratch = std::fs::canonicalize(scratch).context("resolve macOS scratch directory")?;
        let mut cmd = tokio::process::Command::new(SANDBOX_EXEC);
        cmd.args([
            "-p",
            &profile,
            "/bin/bash",
            "--noprofile",
            "--norc",
            "-c",
            command,
        ])
        .current_dir(cwd)
        .env_clear()
        .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
        .env("HOME", &scratch)
        .env("TMPDIR", scratch.join("tmp"))
        .env("LC_ALL", "C")
        .env("TERM", "dumb");
        self.spawn_managed(session, cmd, timeout, "launch macOS kernel sandbox")
            .await
    }

    /// Spawn a persistent `ri-cage-worker` inside a hardened hermetic macOS
    /// Seatbelt sandbox (no network, no `process-fork`, `process-exec` only on
    /// `worker_bin`) with stdin/stdout pipes for multiplexed file/search RPC.
    ///
    /// Tagged with `worker_key` (not `session_id`) so `kill_session` only kills
    /// that session's `bash` jobs and never kills a shared workspace worker.
    pub async fn spawn_caged_worker(
        &self,
        worker_key: &str,
        policy: &SessionPolicyDoc,
        cwd: &Path,
        worker_bin: &Path,
    ) -> Result<ManagedWorkerProcess> {
        let worker_bin =
            std::fs::canonicalize(worker_bin).context("resolve macOS caged worker binary")?;
        let profile = compile_worker_profile(policy, &worker_bin)?;
        let alias_policy = policy.clone();
        tokio::task::spawn_blocking(move || super::aliases::validate(&alias_policy))
            .await
            .context("macOS worker alias-check task failed")??;
        let cwd = std::fs::canonicalize(cwd).context("resolve macOS working directory")?;
        let mut cmd = tokio::process::Command::new(SANDBOX_EXEC);
        cmd.arg("-p")
            .arg(&profile)
            .arg(&worker_bin)
            .arg("--workspace")
            .arg(&cwd)
            .arg("--no-watch")
            .current_dir(&cwd)
            .env_clear()
            .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
            .env("HOME", "/var/empty")
            .env("TMPDIR", "/var/empty")
            .env("LC_ALL", "C")
            .env("TERM", "dumb");
        self.spawn_worker_managed(worker_key, cmd, "launch macOS caged worker")
    }

    /// Spawn a persistent `ri-cage-worker` under Credential Guard (allow-by-default
    /// Seatbelt denying sensitive paths).
    pub async fn spawn_guarded_host_worker(
        &self,
        worker_key: &str,
        denied_paths: &[PathBuf],
        cwd: &Path,
        worker_bin: &Path,
    ) -> Result<ManagedWorkerProcess> {
        let worker_bin =
            std::fs::canonicalize(worker_bin).context("resolve macOS guarded worker binary")?;
        let profile = compile_guarded_host_profile(denied_paths)?;
        let cwd = std::fs::canonicalize(cwd).context("resolve macOS working directory")?;
        let mut cmd = tokio::process::Command::new(SANDBOX_EXEC);
        cmd.arg("-p")
            .arg(&profile)
            .arg(&worker_bin)
            .arg("--workspace")
            .arg(&cwd)
            .current_dir(&cwd);
        self.spawn_worker_managed(worker_key, cmd, "launch macOS guarded host worker")
    }

    /// Spawn a persistent unrestricted `ri-cage-worker` on the host.
    pub async fn spawn_unrestricted_worker(
        &self,
        worker_key: &str,
        cwd: &Path,
        worker_bin: &Path,
    ) -> Result<ManagedWorkerProcess> {
        let worker_bin =
            std::fs::canonicalize(worker_bin).context("resolve macOS host worker binary")?;
        let cwd = std::fs::canonicalize(cwd).context("resolve macOS working directory")?;
        let mut cmd = tokio::process::Command::new(&worker_bin);
        cmd.arg("--workspace").arg(&cwd).current_dir(&cwd);
        self.spawn_worker_managed(worker_key, cmd, "launch macOS unrestricted host worker")
    }

    /// Run a host command under an allow-by-default Seatbelt profile that denies
    /// only sensitive credential/protected paths (Credential Guard).
    pub async fn run_guarded_host(
        &self,
        session: &str,
        denied_paths: &[PathBuf],
        cwd: &Path,
        command: &str,
        timeout: u64,
    ) -> Result<Response> {
        anyhow::ensure!(timeout > 0, "macOS command timeout must be positive");
        let profile = compile_guarded_host_profile(denied_paths)?;
        let cwd = std::fs::canonicalize(cwd).context("resolve macOS working directory")?;
        let mut cmd = tokio::process::Command::new(SANDBOX_EXEC);
        cmd.args(["-p", &profile, "/bin/bash", "-lc", command])
            .current_dir(cwd);
        self.spawn_managed(
            session,
            cmd,
            timeout,
            "launch macOS credential-guarded host command",
        )
        .await
    }

    /// Run an explicitly opted-in unrestricted host command (no Seatbelt profile),
    /// inheriting the user's host environment while retaining process-group kill,
    /// timeout enforcement, and output capping.
    pub async fn run_unrestricted(
        &self,
        session: &str,
        cwd: &Path,
        command: &str,
        timeout: u64,
    ) -> Result<Response> {
        anyhow::ensure!(timeout > 0, "macOS command timeout must be positive");
        let cwd = std::fs::canonicalize(cwd).context("resolve macOS working directory")?;
        let mut cmd = tokio::process::Command::new("/bin/bash");
        cmd.args(["-lc", command]).current_dir(cwd);
        self.spawn_managed(
            session,
            cmd,
            timeout,
            "launch macOS unrestricted host command",
        )
        .await
    }
}

pub async fn run(
    policy: &SessionPolicyDoc,
    cwd: &Path,
    scratch: &Path,
    command: &str,
    timeout: u64,
) -> Result<Response> {
    Runner::default()
        .run("oneshot", policy, cwd, scratch, command, timeout)
        .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::policy::schema::{FsMode, FsRule, NetMode};

    struct Fixture {
        _root: tempfile::TempDir,
        workspace: std::path::PathBuf,
        scratch: std::path::PathBuf,
        outside: std::path::PathBuf,
        policy: SessionPolicyDoc,
    }
    impl Fixture {
        fn new() -> Self {
            let root = tempfile::tempdir().unwrap();
            let workspace = root.path().join("workspace");
            let scratch = root.path().join("scratch");
            let outside = root.path().join("outside");
            for path in [&workspace, &scratch, &outside, &scratch.join("tmp")] {
                std::fs::create_dir_all(path).unwrap();
            }
            let mut policy = SessionPolicyDoc::default();
            policy.net.mode = NetMode::DenyAll;
            for path in [&workspace, &scratch] {
                policy.fs.push(FsRule {
                    path: path.to_string_lossy().into(),
                    mode: FsMode::all(),
                });
            }
            for path in ["/bin", "/usr/bin", "/usr/lib", "/System/Library"] {
                policy.fs.push(FsRule {
                    path: path.into(),
                    mode: FsMode {
                        read: true,
                        write: false,
                        exec: true,
                    },
                });
            }
            policy.fs.push(FsRule {
                path: "/dev/null".into(),
                mode: FsMode {
                    read: true,
                    write: true,
                    exec: false,
                },
            });
            Self {
                _root: root,
                workspace,
                scratch,
                outside,
                policy,
            }
        }
        async fn command(&self, command: &str) -> Response {
            run(&self.policy, &self.workspace, &self.scratch, command, 5)
                .await
                .unwrap()
        }
    }

    #[tokio::test]
    async fn kernel_blocks_outside_reads_writes_and_symlink_escapes() {
        if !available() {
            return;
        }
        assert!(
            available(),
            "macOS Seatbelt must be available for native enforcement tests"
        );
        let fixture = Fixture::new();
        std::fs::write(fixture.outside.join("secret"), "outside-marker").unwrap();
        std::os::unix::fs::symlink(&fixture.outside, fixture.workspace.join("escape")).unwrap();
        let response = fixture.command("printf workspace-marker > note; /bin/cat note; /bin/cat escape/secret; printf changed > escape/secret; /bin/ln escape/secret stolen; /bin/cat stolen").await;
        let Response::Spawn {
            stdout,
            stderr,
            exit_code,
            ..
        } = response
        else {
            panic!("wrong response")
        };
        assert_eq!(stdout, "workspace-marker");
        assert_ne!(exit_code, Some(0));
        assert!(stderr.contains("not permitted"), "{stderr}");
        assert_eq!(
            std::fs::read_to_string(fixture.outside.join("secret")).unwrap(),
            "outside-marker"
        );
    }

    #[tokio::test]
    async fn preexisting_hardlink_cannot_expose_an_outside_file() {
        let fixture = Fixture::new();
        let secret = fixture.outside.join("secret");
        std::fs::write(&secret, "outside-marker").unwrap();
        std::fs::hard_link(secret, fixture.workspace.join("alias")).unwrap();
        let response = run(
            &fixture.policy,
            &fixture.workspace,
            &fixture.scratch,
            "touch launched; /bin/cat alias",
            5,
        )
        .await;
        assert!(response
            .unwrap_err()
            .to_string()
            .contains("hard-link alias"));
        assert!(!fixture.workspace.join("launched").exists());
    }

    #[tokio::test]
    async fn internal_aliases_are_safe_and_new_links_to_toolchains_are_denied() {
        if !available() {
            return;
        }
        let mut fixture = Fixture::new();
        let internal = fixture.workspace.join("source");
        std::fs::write(&internal, "internal-marker").unwrap();
        std::fs::hard_link(&internal, fixture.workspace.join("internal-alias")).unwrap();
        let toolchain = fixture.outside.join("toolchain");
        std::fs::create_dir(&toolchain).unwrap();
        std::fs::write(toolchain.join("immutable"), "keep-me").unwrap();
        fixture.policy.fs.push(FsRule {
            path: toolchain.to_string_lossy().into(),
            mode: FsMode {
                read: true,
                write: false,
                exec: true,
            },
        });
        std::os::unix::fs::symlink(toolchain, fixture.workspace.join("toolchain")).unwrap();
        let response = fixture.command("cat internal-alias; ln toolchain/immutable stolen; printf changed > toolchain/immutable").await;
        let Response::Spawn {
            stdout, exit_code, ..
        } = response
        else {
            panic!("wrong response")
        };
        assert_eq!(stdout, "internal-marker");
        assert_ne!(exit_code, Some(0));
        assert!(!fixture.workspace.join("stolen").exists());
        assert_eq!(
            std::fs::read_to_string(fixture.outside.join("toolchain/immutable")).unwrap(),
            "keep-me"
        );
    }

    #[tokio::test]
    async fn explicit_deny_beats_a_writable_parent_and_environment_is_clean() {
        if !available() {
            return;
        }
        let mut fixture = Fixture::new();
        let secret = fixture.workspace.join("secret");
        std::fs::write(&secret, "protected-marker").unwrap();
        fixture.policy.fs.push(FsRule {
            path: secret.to_string_lossy().into(),
            mode: FsMode::none(),
        });
        let response = fixture.command("/bin/cat secret; printf replaced > secret; printf 'home=%s key=%s' \"$HOME\" \"${RI_TEST_SECRET-unset}\"").await;
        let Response::Spawn { stdout, stderr, .. } = response else {
            panic!("wrong response")
        };
        assert!(!stdout.contains("protected-marker"));
        assert!(stdout.contains("key=unset"));
        assert!(stdout.contains(fixture.scratch.to_str().unwrap()));
        assert!(stderr.contains("not permitted"));
        assert_eq!(std::fs::read_to_string(secret).unwrap(), "protected-marker");
    }

    #[tokio::test]
    async fn development_mutations_preserve_outside_and_readonly_sentinels() {
        if !available() {
            return;
        }
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let mut fixture = Fixture::new();
        let readonly = fixture.outside.join("toolchain");
        std::fs::create_dir(&readonly).unwrap();
        let sentinel = readonly.join("sentinel");
        std::fs::write(&sentinel, "keep-me").unwrap();
        let before = std::fs::metadata(&sentinel).unwrap();
        fixture.policy.fs.push(FsRule {
            path: readonly.to_string_lossy().into(),
            mode: FsMode {
                read: true,
                write: false,
                exec: true,
            },
        });
        std::os::unix::fs::symlink(&readonly, fixture.workspace.join("outside-link")).unwrap();
        let response = fixture.command("set -eu; mkdir generated; printf source > generated/first; chmod 600 generated/first; touch -t 202001010000 generated/first; mv generated/first generated/second; cat generated/second; rm generated/second; rmdir generated; printf pipe | cat; rm outside-link").await;
        let Response::Spawn {
            stdout,
            stderr,
            exit_code,
            ..
        } = response
        else {
            panic!("wrong response")
        };
        assert_eq!(exit_code, Some(0), "{stderr}");
        assert_eq!(stdout, "sourcepipe");
        assert!(!fixture.workspace.join("outside-link").exists());
        for command in [
            format!("printf changed > '{}'", sentinel.display()),
            format!("chmod 777 '{}'", sentinel.display()),
            format!("touch -t 202101010000 '{}'", sentinel.display()),
            format!("rm '{}'", sentinel.display()),
            format!("mv '{}' stolen", sentinel.display()),
            format!("mkdir '{}/new'", readonly.display()),
            format!("rmdir '{}'", readonly.display()),
            format!(
                "mv '{}' '{}/renamed'",
                fixture.workspace.display(),
                fixture.outside.display()
            ),
        ] {
            let response = fixture.command(&command).await;
            let Response::Spawn {
                exit_code, stderr, ..
            } = response
            else {
                panic!("wrong response")
            };
            assert_ne!(exit_code, Some(0), "outside mutation succeeded: {command}");
            assert!(stderr.contains("not permitted"), "{command}: {stderr}");
            assert_eq!(std::fs::read_to_string(&sentinel).unwrap(), "keep-me");
            let after = std::fs::metadata(&sentinel).unwrap();
            assert_eq!(after.permissions().mode(), before.permissions().mode());
            assert_eq!(
                (after.mtime(), after.mtime_nsec()),
                (before.mtime(), before.mtime_nsec())
            );
            assert!(fixture.workspace.is_dir());
            assert!(!readonly.join("new").exists());
        }
    }

    #[tokio::test]
    async fn shared_native_compiler_builds_and_executes_workspace_artifacts() {
        if !available() {
            return;
        }
        let mut fixture = Fixture::new();
        let discover = |argument: &str| {
            let output = std::process::Command::new("/usr/bin/xcrun")
                .args(argument.split_whitespace())
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "xcrun: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            std::path::PathBuf::from(String::from_utf8(output.stdout).unwrap().trim())
        };
        let compiler = discover("--find clang");
        let sdk = std::fs::canonicalize(discover("--show-sdk-path")).unwrap();
        let toolchain = compiler.parent().unwrap().parent().unwrap();
        for path in [toolchain, sdk.as_path()] {
            fixture.policy.fs.push(FsRule {
                path: path.to_string_lossy().into(),
                mode: FsMode {
                    read: true,
                    write: false,
                    exec: true,
                },
            });
        }
        std::fs::write(
            fixture.workspace.join("test.c"),
            "#include <stdio.h>\nint main(void) { puts(\"native-build-ok\"); return 0; }\n",
        )
        .unwrap();
        // Paths are host-discovered, but quote them as shell data even when an
        // Xcode installation's directory name contains spaces or apostrophes.
        let quote = |path: &Path| format!("'{}'", path.to_str().unwrap().replace('\'', "'\"'\"'"));
        let command = format!(
            "set -eu; {} -isysroot {} test.c -o test; ./test",
            quote(&compiler),
            quote(&sdk)
        );
        let response = fixture.command(&command).await;
        let Response::Spawn {
            exit_code,
            stdout,
            stderr,
            ..
        } = response
        else {
            panic!("wrong response")
        };
        assert_eq!(exit_code, Some(0), "{stderr}");
        assert_eq!(stdout, "native-build-ok\n");
        assert!(fixture.workspace.join("test").is_file());
    }

    #[tokio::test]
    async fn internal_hardlinks_work_and_link_sources_and_destinations_stay_writable() {
        if !available() {
            return;
        }
        let fixture = Fixture::new();
        let outside = fixture.outside.join("secret");
        std::fs::write(&outside, "keep-me").unwrap();
        let response = fixture.command("set -eu; printf inside > source; ln source alias; cat alias; printf updated > alias; cat source").await;
        let Response::Spawn {
            exit_code,
            stdout,
            stderr,
            ..
        } = response
        else {
            panic!("wrong response")
        };
        assert_eq!(exit_code, Some(0), "{stderr}");
        assert_eq!(stdout, "insideupdated");
        for command in [
            format!("ln '{}' stolen", outside.display()),
            format!("ln source '{}/exported'", fixture.outside.display()),
        ] {
            let response = fixture.command(&command).await;
            let Response::Spawn { exit_code, .. } = response else {
                panic!("wrong response")
            };
            assert_ne!(exit_code, Some(0), "forbidden link succeeded: {command}");
        }
        assert_eq!(std::fs::read_to_string(&outside).unwrap(), "keep-me");
        assert!(!fixture.workspace.join("stolen").exists());
        assert!(!fixture.outside.join("exported").exists());
    }

    #[tokio::test]
    async fn nested_rules_restrict_reads_exec_and_allow_writable_exceptions() {
        if !available() {
            return;
        }
        let mut fixture = Fixture::new();
        let readonly = fixture.workspace.join("readonly");
        let writable = readonly.join("output");
        let writeonly = fixture.workspace.join("writeonly");
        for path in [&readonly, &writable, &writeonly] {
            std::fs::create_dir_all(path).unwrap();
        }
        std::fs::copy("/usr/bin/true", readonly.join("executable")).unwrap();
        std::fs::write(readonly.join("note"), "readonly-marker").unwrap();
        std::fs::write(writeonly.join("secret"), "unreadable-marker").unwrap();
        for (path, mode) in [
            (
                &readonly,
                FsMode {
                    read: true,
                    write: false,
                    exec: false,
                },
            ),
            (&writable, FsMode::all()),
            (
                &writeonly,
                FsMode {
                    read: false,
                    write: true,
                    exec: false,
                },
            ),
        ] {
            fixture.policy.fs.push(FsRule {
                path: path.to_string_lossy().into(),
                mode,
            });
        }
        let response = fixture.command("cat readonly/note; printf changed > readonly/note; ./readonly/executable; cat writeonly/secret; printf allowed > readonly/output/result; cat readonly/output/result").await;
        let Response::Spawn {
            stdout,
            stderr,
            exit_code,
            ..
        } = response
        else {
            panic!("wrong response")
        };
        assert_eq!(stdout, "readonly-markerallowed");
        assert_eq!(exit_code, Some(0), "{stderr}");
        assert!(stderr.contains("not permitted"), "{stderr}");
        assert!(stderr.contains("readonly/executable"), "{stderr}");
        assert!(stderr.contains("writeonly/secret"), "{stderr}");
        assert_eq!(
            std::fs::read_to_string(readonly.join("note")).unwrap(),
            "readonly-marker"
        );
    }

    #[tokio::test]
    async fn writable_exception_still_checks_external_hardlinks() {
        let mut fixture = Fixture::new();
        let readonly = fixture.workspace.join("readonly");
        let writable = readonly.join("output");
        std::fs::create_dir_all(&writable).unwrap();
        let secret = fixture.outside.join("secret");
        std::fs::write(&secret, "protected-marker").unwrap();
        std::fs::hard_link(secret, writable.join("alias")).unwrap();
        for (path, mode) in [
            (
                &readonly,
                FsMode {
                    read: true,
                    write: false,
                    exec: false,
                },
            ),
            (&writable, FsMode::all()),
        ] {
            fixture.policy.fs.push(FsRule {
                path: path.to_string_lossy().into(),
                mode,
            });
        }
        let error = run(
            &fixture.policy,
            &fixture.workspace,
            &fixture.scratch,
            "touch launched; cat readonly/output/alias",
            5,
        )
        .await
        .unwrap_err();
        assert!(error.to_string().contains("hard-link alias"), "{error}");
        assert!(!fixture.workspace.join("launched").exists());
    }

    #[tokio::test]
    async fn duplicate_resolved_paths_use_last_mode_and_pin_explicit_denies() {
        if !available() {
            return;
        }
        let mut fixture = Fixture::new();
        let restricted = fixture.workspace.join("restricted");
        std::fs::create_dir(&restricted).unwrap();
        std::fs::write(restricted.join("note"), "keep-me").unwrap();
        let alias = fixture.workspace.join("alias");
        std::os::unix::fs::symlink(&restricted, &alias).unwrap();
        for (path, mode) in [
            (&restricted, FsMode::all()),
            (
                &alias,
                FsMode {
                    read: true,
                    write: false,
                    exec: false,
                },
            ),
        ] {
            fixture.policy.fs.push(FsRule {
                path: path.to_string_lossy().into(),
                mode,
            });
        }
        let response = fixture
            .command("printf changed > restricted/note; cat restricted/note")
            .await;
        let Response::Spawn { stdout, stderr, .. } = response else {
            panic!("wrong response")
        };
        assert_eq!(stdout, "keep-me", "{stderr}");
        assert!(stderr.contains("not permitted"), "{stderr}");
        fixture.policy.fs.push(FsRule {
            path: restricted.to_string_lossy().into(),
            mode: FsMode::none(),
        });
        fixture.policy.fs.push(FsRule {
            path: alias.to_string_lossy().into(),
            mode: FsMode::all(),
        });
        let response = fixture
            .command("cat alias/note; printf changed > restricted/note")
            .await;
        let Response::Spawn {
            stdout, exit_code, ..
        } = response
        else {
            panic!("wrong response")
        };
        assert!(stdout.is_empty());
        assert_ne!(exit_code, Some(0));
        assert_eq!(
            std::fs::read_to_string(restricted.join("note")).unwrap(),
            "keep-me"
        );
    }

    #[tokio::test]
    async fn unsupported_policy_never_launches_the_command() {
        let fixture = Fixture::new();
        // Address filtering and session loopback are the requests this backend
        // cannot represent; both must refuse the launch rather than run the
        // command with weaker enforcement. (`public` is now web egress and
        // `all` is unrestricted, so neither belongs in this list.)
        for unsupported in [
            |policy: &mut SessionPolicyDoc| policy.net.mode = NetMode::Allowlist,
            |policy: &mut SessionPolicyDoc| policy.flags.connect_loopback = true,
        ] {
            let mut policy = fixture.policy.clone();
            unsupported(&mut policy);
            assert!(run(
                &policy,
                &fixture.workspace,
                &fixture.scratch,
                "touch launched",
                5
            )
            .await
            .is_err());
            assert!(!fixture.workspace.join("launched").exists());
        }
    }

    #[tokio::test]
    async fn hermetic_network_and_foreign_process_signals_are_denied() {
        if !available() {
            return;
        }
        let fixture = Fixture::new();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let command = format!(
            "kill -0 {}; /usr/bin/curl --silent --show-error --max-time 1 http://{}/",
            std::process::id(),
            listener.local_addr().unwrap()
        );
        let response = fixture.command(&command).await;
        let Response::Spawn {
            stderr, exit_code, ..
        } = response
        else {
            panic!("wrong response")
        };
        assert_ne!(exit_code, Some(0));
        assert!(stderr.contains("not permitted"), "{stderr}");
        assert_eq!(
            listener.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
    }

    #[tokio::test]
    async fn timeout_and_deprovision_stop_running_jobs() {
        if !available() {
            return;
        }
        let fixture = Fixture::new();
        let started = std::time::Instant::now();
        let response = run(
            &fixture.policy,
            &fixture.workspace,
            &fixture.scratch,
            "/bin/sleep 30 & wait",
            1,
        )
        .await
        .unwrap();
        assert!(matches!(response, Response::Spawn { killed: true, .. }));
        assert!(started.elapsed() < Duration::from_secs(3));
        let runner = Runner::default();
        let running = runner.clone();
        let workspace = fixture.workspace.clone();
        let scratch = fixture.scratch.clone();
        let policy = fixture.policy.clone();
        let task = tokio::spawn(async move {
            running
                .run(
                    "delete-me",
                    &policy,
                    &workspace,
                    &scratch,
                    "echo started > started; /bin/sleep 30 & wait",
                    20,
                )
                .await
        });
        tokio::time::timeout(Duration::from_secs(3), async {
            while !fixture.workspace.join("started").exists() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        runner.kill_session("delete-me");
        tokio::time::timeout(Duration::from_secs(2), task)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
    }

    #[tokio::test]
    async fn guarded_host_allows_outside_files_but_blocks_denied_credentials() {
        if !available() {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let allowed_dir = root.path().join("allowed");
        let secret_dir = root.path().join("fake_ssh");
        std::fs::create_dir_all(&allowed_dir).unwrap();
        std::fs::create_dir_all(&secret_dir).unwrap();
        std::fs::write(allowed_dir.join("note.txt"), "host-readable").unwrap();
        std::fs::write(secret_dir.join("id_ed25519"), "super-secret-key").unwrap();

        let runner = Runner::default();
        let cmd = format!(
            "cat '{}/note.txt'; printf '|'; cat '{}/id_ed25519'",
            allowed_dir.display(),
            secret_dir.display()
        );
        let Response::Spawn {
            stdout,
            stderr,
            exit_code,
            ..
        } = runner
            .run_guarded_host(
                "guarded-1",
                std::slice::from_ref(&secret_dir),
                root.path(),
                &cmd,
                5,
            )
            .await
            .unwrap()
        else {
            panic!("wrong response");
        };
        assert_eq!(stdout, "host-readable|", "{stderr}");
        assert_ne!(exit_code, Some(0));
        assert!(stderr.contains("not permitted"), "{stderr}");
    }

    #[tokio::test]
    async fn unrestricted_host_runs_outside_workspace_and_enforces_timeout() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("hello.txt");
        let runner = Runner::default();
        let cmd = format!(
            "printf unrestricted-ok > '{}' && cat '{}'",
            file.display(),
            file.display()
        );
        let Response::Spawn {
            stdout,
            stderr,
            exit_code,
            killed,
        } = runner
            .run_unrestricted("host-1", root.path(), &cmd, 5)
            .await
            .unwrap()
        else {
            panic!("wrong response");
        };
        assert!(!killed);
        assert_eq!(exit_code, Some(0), "{stderr}");
        assert_eq!(stdout, "unrestricted-ok");

        let started = std::time::Instant::now();
        let Response::Spawn { killed, .. } = runner
            .run_unrestricted("host-1", root.path(), "/bin/sleep 30 & wait", 1)
            .await
            .unwrap()
        else {
            panic!("wrong response");
        };
        assert!(killed);
        assert!(started.elapsed() < Duration::from_secs(3));
    }

    #[tokio::test]
    async fn custom_localhost_grant_allows_loopback_while_keeping_fs_sandboxed() {
        if !available() {
            return;
        }
        let mut fixture = Fixture::new();
        fixture.policy.fs.push(FsRule {
            path: "/etc".into(),
            mode: FsMode {
                read: true,
                write: false,
                exec: false,
            },
        });
        std::fs::write(fixture.outside.join("secret"), "outside-secret").unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let accept_task = tokio::spawn(async move {
            use tokio::io::AsyncWriteExt;
            if let Ok(Ok((mut stream, _))) =
                tokio::time::timeout(Duration::from_secs(3), listener.accept()).await
            {
                let _ = stream
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok")
                    .await;
            }
        });
        let runner = Runner::default();
        let cmd = format!(
            "/usr/bin/curl --silent --show-error --max-time 2 http://{addr}/; printf '|'; /bin/cat '{}/secret'",
            fixture.outside.display()
        );
        let Response::Spawn {
            stdout,
            stderr,
            exit_code,
            ..
        } = runner
            .run_with_localhost(
                "custom-1",
                &fixture.policy,
                true,
                &fixture.workspace,
                &fixture.scratch,
                &cmd,
                5,
            )
            .await
            .unwrap()
        else {
            panic!("wrong response");
        };
        let _ = accept_task.await;
        assert_eq!(
            stdout, "ok|",
            "expected localhost ok and blocked outside file; stderr={stderr}"
        );
        assert_ne!(exit_code, Some(0));
        assert!(stderr.contains("not permitted"), "{stderr}");
    }
}
