//! ri-cage backend integration suite (gateway only): drives the real engine
//! cage path — lazy provisioning, policy hot-swap across workspaces, deny
//! surfacing in ToolResults, cross-session isolation, timeouts, concurrency,
//! and deprovisioning — against a running ripd.
//!
//! Skipped unless run explicitly (and only meaningful with a live daemon):
//!   just cage-e2e          (starts ripd, runs this, cleans up)

#![allow(clippy::await_holding_lock)]

use ri_sdk::extension::{Extension, ToolContext};
use ri_server::cage as server_cage;
use ri_server::extensions::bash::BashExtension;

#[derive(serde::Serialize)]
struct CommandArgs<'a> {
    command: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    timeout: Option<u32>,
}

fn command_args(command: impl AsRef<str>) -> ri_sdk::extension::ToolArguments {
    serde_json::to_string(&CommandArgs {
        command: command.as_ref(),
        timeout: None,
    })
    .unwrap()
    .into()
}

fn command_args_timeout(
    command: impl AsRef<str>,
    timeout: u32,
) -> ri_sdk::extension::ToolArguments {
    serde_json::to_string(&CommandArgs {
        command: command.as_ref(),
        timeout: Some(timeout),
    })
    .unwrap()
    .into()
}

mod cage {
    use super::server_cage;

    pub use server_cage::cage_available;
    pub use server_cage::CageConfig;

    /// One live cage coordinator owned by a single test.
    ///
    /// Tests build their own instead of sharing a process-global coordinator
    /// keyed off the environment: nothing leaks between tests, the posture a
    /// test asks for is the posture it gets, and the suite therefore needs no
    /// lock to run — in parallel or otherwise.
    pub struct LiveCage {
        coordinator: server_cage::CageCoordinator,
    }

    impl LiveCage {
        /// The deployment's own configuration (real socket, real scratch).
        pub fn from_env() -> Self {
            Self::with(|_| {})
        }

        /// Start from explicit defaults and adjust them for this test.
        pub fn with(edit: impl FnOnce(&mut CageConfig)) -> Self {
            let mut config = CageConfig::default();
            edit(&mut config);
            Self {
                coordinator: server_cage::CageCoordinator::new(config),
            }
        }

        /// An explicit network posture, without touching the environment.
        ///
        /// Takes the stored posture spelling — `hermetic`, `public` or
        /// `allowlist` — not the internal `net_mode` the policy compiler uses;
        /// anything else fails closed.
        pub fn with_net_posture(posture: &str, allowlist: Vec<String>) -> Self {
            Self::with(|config| config.apply_net_posture(posture, allowlist))
        }

        pub async fn run(
            &self,
            session_id: &str,
            workspace: &std::path::PathBuf,
            command: &str,
            timeout_secs: u64,
        ) -> anyhow::Result<ri_sdk::extension::ToolResult> {
            self.coordinator
                .run_caged(session_id, workspace, command, timeout_secs)
                .await
        }

        pub async fn deprovision(&self, session_id: &str) {
            self.coordinator.deprovision(session_id).await;
        }
    }
}

fn workspace(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("ri-engine-cage-e2e-{name}"));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn skip_unless_live() -> bool {
    if !cage::cage_available() {
        eprintln!("SKIP: ripd control socket not answering");
        return false;
    }
    true
}

fn session(name: &str) -> String {
    format!("e2e-{name}-{}", std::process::id())
}

/// Minimal ToolContext for driving the real BashExtension against ripd.
fn tool_context(session_id: &str, ws: &std::path::Path) -> ToolContext {
    ToolContext {
        working_dir: ws.to_path_buf(),
        env: std::collections::HashMap::new(),
        cancel_token: Default::default(),
        timeout_secs: 30,
        progress_tx: None,
        engine_event_tx: None,
        session_id: Some(session_id.to_string()),
        current_tool_call_id: None,
        provider_name: None,
        provider_api_url: None,
        provider_api_key: None,
        provider_model: None,
        last_screenshot_path: None,
    }
}

#[tokio::test]
#[ignore = "needs a running ripd + BPF LSM gateway (just cage-e2e)"]
async fn engine_cage_path_end_to_end() {
    if !skip_unless_live() {
        return;
    }
    let live = cage::LiveCage::from_env();
    let ws = workspace("ws");
    let session_id = session("basic");

    // 1. First use provisions the session lazily; pwd lands in the workspace.
    let r = live
        .run(&session_id, &ws, "pwd", 10)
        .await
        .expect("run pwd");
    assert!(r.is_success(), "pwd should succeed: {r:?}");
    assert_eq!(
        r.output.trim(),
        ws.canonicalize().unwrap().display().to_string()
    );

    // 2. Workspace writes are allowed.
    let r = live
        .run(&session_id, &ws, "echo ok > out.txt && cat out.txt", 10)
        .await
        .expect("run write");
    assert!(
        r.is_success() && r.output.contains("ok"),
        "workspace write should work: {r:?}"
    );

    // 3. Deny surfacing: /etc/shadow read is blocked and annotated.
    let r = live
        .run(&session_id, &ws, "cat /etc/shadow", 10)
        .await
        .expect("run shadow");
    assert!(!r.is_success(), "shadow read must fail: {r:?}");
    assert!(
        r.error_message().unwrap_or("").contains("ri-cage"),
        "denial should be annotated: {r:?}"
    );

    // 3b. The denial landed in ripd's audit trail, attributed to this session.
    let audit_dir = ri_server::cage::CageConfig::default().audit_dir;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let mut audit_hit = false;
    while std::time::Instant::now() < deadline {
        if let Ok(entries) = std::fs::read_dir(&audit_dir) {
            for e in entries.flatten() {
                if let Ok(content) = std::fs::read_to_string(e.path()) {
                    if content.contains(&session_id) && content.contains("file_open") {
                        audit_hit = true;
                    }
                }
            }
        }
        if audit_hit {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    }
    assert!(audit_hit, "shadow denial should appear in the audit trail");

    // 4. Policy hot-swap: a second workspace gets its own policy on push.
    let ws2 = workspace("ws2");
    let r = live
        .run(&session_id, &ws2, "echo two > second.txt", 10)
        .await
        .expect("run second ws");
    assert!(
        r.is_success(),
        "second workspace should work after hot-swap: {r:?}"
    );

    // 5. Deprovision cleans up the session.
    live.deprovision(&session_id).await;
}

#[tokio::test]
#[ignore = "needs a running ripd + BPF LSM gateway (just cage-e2e)"]
async fn engine_bash_extension_drives_the_cage() {
    if !skip_unless_live() {
        return;
    }
    let live = cage::LiveCage::from_env();
    let extension = BashExtension::new();
    assert!(
        extension.is_available(),
        "bash tool must be available when ripd is live"
    );

    let ws = workspace("bash-ext");
    let sid = session("bash-ext");
    let ctx = tool_context(&sid, &ws);

    // Persistence across two tool calls in the same engine session.
    let write = extension
        .execute(command_args("printf 'persisted\n' > generated.txt"), &ctx)
        .await
        .expect("execute write");
    assert!(write.is_success(), "write failed: {write:?}");
    let read = extension
        .execute(command_args("cat generated.txt"), &ctx)
        .await
        .expect("execute read");
    assert!(
        read.is_success() && read.output.contains("persisted"),
        "read failed: {read:?}"
    );

    // Deny surfacing through the tool path.
    let shadow = extension
        .execute(command_args("cat /etc/shadow"), &ctx)
        .await
        .expect("execute shadow");
    assert!(!shadow.is_success(), "shadow read must fail: {shadow:?}");
    assert!(
        shadow
            .error_message()
            .unwrap_or("")
            .contains("blocked by the session policy"),
        "denial must be annotated: {shadow:?}"
    );

    // Private-IP connect denied through the tool path.
    let net = extension
        .execute(
            command_args("python3 -c 'import socket; s=socket.socket(); s.settimeout(3); s.connect((\"10.0.0.1\", 80))'"),
            &ctx,
        )
        .await
        .expect("execute net");
    assert!(!net.is_success(), "private connect must fail: {net:?}");

    live.deprovision(&sid).await;
}

#[tokio::test]
#[ignore = "needs a running ripd + BPF LSM gateway (just cage-e2e)"]
async fn engine_sessions_are_blind_to_each_other() {
    if !skip_unless_live() {
        return;
    }
    let live = cage::LiveCage::from_env();
    let ws_a = workspace("blind-a");
    let ws_b = workspace("blind-b");
    let sid_a = session("blind-a");
    let sid_b = session("blind-b");

    // A drops a secret.
    let r = live
        .run(&sid_a, &ws_a, "echo topsecret > secret.txt", 10)
        .await
        .expect("a writes");
    assert!(r.is_success(), "secret write failed: {r:?}");

    // B cannot read A's workspace file — sessions are blind by default.
    let secret = ws_a.join("secret.txt");
    let r = live
        .run(&sid_b, &ws_b, &format!("cat {}", secret.display()), 10)
        .await
        .expect("b reads");
    assert!(!r.is_success(), "cross-session read must fail: {r:?}");
    assert!(
        r.error_message().unwrap_or("").contains("ri-cage"),
        "cross-session deny must be annotated: {r:?}"
    );

    // A's per-session scratch dir is equally off-limits to B.
    let cfg = ri_server::cage::CageConfig::default();
    let a_scratch = cfg.scratch_dir.join(&sid_a);
    let a_scratch_file = a_scratch.join("notes.txt");
    let r = live
        .run(
            &sid_a,
            &ws_a,
            &format!("echo mine > {}", a_scratch_file.display()),
            10,
        )
        .await
        .expect("a scratch write");
    assert!(r.is_success(), "scratch write failed: {r:?}");
    let r = live
        .run(
            &sid_b,
            &ws_b,
            &format!("cat {}", a_scratch_file.display()),
            10,
        )
        .await
        .expect("b scratch read");
    assert!(
        !r.is_success(),
        "cross-session scratch read must fail: {r:?}"
    );

    // B cannot create files in A's workspace either.
    let planted = ws_a.join("planted.txt");
    let r = live
        .run(&sid_b, &ws_b, &format!("touch {}", planted.display()), 10)
        .await
        .expect("b creates");
    assert!(!r.is_success(), "cross-session create must fail: {r:?}");
    assert!(!planted.exists(), "planted file must not exist");

    live.deprovision(&sid_a).await;
    live.deprovision(&sid_b).await;
}

#[tokio::test]
#[ignore = "needs a running ripd + BPF LSM gateway (just cage-e2e)"]
async fn engine_concurrent_calls_and_timeout_kill() {
    if !skip_unless_live() {
        return;
    }
    let live = cage::LiveCage::from_env();
    let ws = workspace("conc");
    let sid = session("conc");

    // Concurrent tool calls against one session: the per-session lock
    // serializes policy maintenance, both spawns must complete.
    let (a, b) = tokio::join!(
        live.run(&sid, &ws, "echo a", 10),
        live.run(&sid, &ws, "echo b", 10)
    );
    let (a, b) = (a.expect("call a"), b.expect("call b"));
    assert!(
        a.is_success() && a.output.contains('a'),
        "call a failed: {a:?}"
    );
    assert!(
        b.is_success() && b.output.contains('b'),
        "call b failed: {b:?}"
    );

    // Timeout kills the cgroup and the result carries the annotation.
    let r = live.run(&sid, &ws, "sleep 30", 2).await.expect("sleep");
    assert!(!r.is_success(), "timed-out sleep must fail: {r:?}");
    assert!(
        r.error_message().unwrap_or("").contains("timed out"),
        "timeout annotation missing: {r:?}"
    );

    // Missing workspace fails closed (no uncontained fallback).
    let missing = std::env::temp_dir().join("ri-engine-cage-e2e-does-not-exist");
    let err = live.run(&sid, &missing, "pwd", 5).await;
    assert!(err.is_err(), "missing workspace must fail closed: {err:?}");

    // Deprovision is idempotent.
    live.deprovision(&sid).await;
    live.deprovision(&sid).await;
}

/// P0 gate (docs/plans/ri-bash-first.md §9): a real repo-editing task
/// runs end-to-end in the cage using ONLY the bash path — including a
/// tool the session provisions for itself with uvx — with deny surfacing
/// and audit attribution.
#[tokio::test]
#[ignore = "needs a running ripd + BPF LSM gateway (just bash-first-e2e)"]
async fn bash_first_repo_editing_task_with_uvx_end_to_end() {
    if !skip_unless_live() {
        return;
    }
    let live = cage::LiveCage::from_env();
    let ws = workspace("bash-first");
    let session_id = session("bash-first");
    let ws_dir = std::fs::canonicalize(&ws).unwrap();

    // Drive exactly what the bash extension drives: same env prefix
    // (uv bin dir + session bins on PATH, uv writes pinned to
    // session-owned dirs), same run_caged path.
    let cmd = |script: &str| {
        format!(
            "{}{}",
            ri_server::extensions::bash::bash_env_prefix(
                &session_id,
                &cage::CageConfig::default()
            ),
            script
        )
    };

    // ── 1. Build a tiny repo with a planted bug, using only bash. ──
    let write_repo = live.run(
        &session_id,
        &ws_dir,
        &cmd("cat > main.py <<'EOF'\ndef add(a, b):\n    return a - b\nEOF\ncat > test_main.py <<'EOF'\nimport main\nassert main.add(2, 3) == 5, 'add is broken'\nprint('tests pass')\nEOF\nls"),
        10,
    )
    .await
    .expect("write repo via bash");
    assert!(write_repo.is_success(), "{write_repo:?}");
    assert!(write_repo.output.contains("main.py"));
    assert!(write_repo.output.contains("test_main.py"));

    // ── 2. The test fails (planted bug) — the model would see this. ──
    let failing = live
        .run(&session_id, &ws_dir, &cmd("python3 test_main.py"), 10)
        .await
        .expect("run failing test");
    assert!(
        !failing.is_success(),
        "planted bug must fail the test: {failing:?}"
    );

    // ── 3. Fix the bug with sed and re-run; tests pass. ──
    let fix = live.run(
        &session_id,
        &ws_dir,
        &cmd("cat main.py; sed -i 's/return a - b/return a + b/' main.py; echo sed_rc=$?; cat main.py; python3 test_main.py"),
        10,
    )
    .await
    .expect("fix and re-run");
    assert!(fix.is_success(), "{fix:?}");
    assert!(fix.output.contains("tests pass"), "{fix:?}");

    // ── 4. The session provisions a tool for itself with uvx and uses
    // it — downloads, builds the env in the session-owned uv dirs, and
    // executes inside the cage. ──
    let uvx = live
        .run(&session_id, &ws_dir, &cmd("uvx cowsay -t 'hello ri'"), 300)
        .await
        .expect("uvx provisioning");
    assert!(uvx.is_success(), "uvx must work inside the cage: {uvx:?}");
    assert!(uvx.output.contains("hello ri"), "{uvx:?}");

    // uv wrote everything into session-owned dirs under the scratch root.
    let scratch = cage::CageConfig::default().scratch_dir.join(&session_id);
    for dir in ["uv-cache", "uv-python", "venv", "uv-tools"] {
        assert!(
            scratch.join(dir).exists(),
            "uv dir must exist under the session scratch: {}",
            scratch.join(dir).display()
        );
    }

    // ── 5. Deny surfacing: /etc/shadow is blocked and annotated. ──
    let denied = live
        .run(&session_id, &ws_dir, &cmd("cat /etc/shadow"), 10)
        .await
        .expect("shadow read");
    assert!(!denied.is_success(), "shadow read must fail: {denied:?}");
    let err = denied.error_message().unwrap_or("");
    assert!(err.contains("ri-cage"), "denial must be annotated: {err}");

    // ── 6. The denial lands in ripd's audit trail, attributed to this
    // session (same polling pattern as the existing cage e2e). ──
    let audit_dir = cage::CageConfig::default().audit_dir;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let mut audit_hit = false;
    while std::time::Instant::now() < deadline {
        if let Ok(entries) = std::fs::read_dir(&audit_dir) {
            for e in entries.flatten() {
                if let Ok(content) = std::fs::read_to_string(e.path()) {
                    if content.contains(&session_id) && content.contains("file_open") {
                        audit_hit = true;
                    }
                }
            }
        }
        if audit_hit {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    }
    assert!(audit_hit, "shadow denial should appear in the audit trail");

    // ── 6b. Tool-attributed spawn records (plan §6.4): every bash cell
    // lands as a `spawn` JSONL line carrying tool=, command, cwd, pid.
    let mut spawn_hit = false;
    while std::time::Instant::now() < deadline {
        if let Ok(entries) = std::fs::read_dir(&audit_dir) {
            for e in entries.flatten() {
                if let Ok(content) = std::fs::read_to_string(e.path()) {
                    if content.contains(&session_id)
                        && content.contains("\"hook\":\"spawn\"")
                        && content.contains("\"tool\":\"bash\"")
                        && content.contains("\"command\":")
                    {
                        spawn_hit = true;
                    }
                }
            }
        }
        if spawn_hit {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    }
    assert!(
        spawn_hit,
        "bash spawns must be audit-attributed with tool=bash"
    );

    live.deprovision(&session_id).await;
}

/// P1 (plan §9): net postures enforce as documented — hermetic sessions
/// resolve nothing and reach nothing; allowlist sessions reach only
/// listed hosts; public sessions reach the internet.
#[tokio::test]
#[ignore = "needs a running ripd + BPF LSM gateway (just bash-first-e2e)"]
async fn bash_first_net_profiles_enforce_in_the_cage() {
    if !skip_unless_live() {
        return;
    }
    let ws = workspace("profiles");
    let ws_dir = std::fs::canonicalize(&ws).unwrap();

    // Hermetic: DNS socket + UDP/TCP all fail closed. Each posture gets its own
    // cage, so nothing depends on process env or on test order.
    let hermetic_cage = cage::LiveCage::with_net_posture("hermetic", Vec::new());
    let hermetic = hermetic_cage
        .run(
            &session("hermetic"),
            &ws_dir,
            "getent hosts pypi.org; echo rc=$?",
            15,
        )
        .await
        .expect("hermetic lookup");

    assert!(
        !hermetic.is_success() || !hermetic.output.contains("151.101"),
        "hermetic must not resolve: {hermetic:?}"
    );

    // Allowlist: only 1.1.1.1 reachable.
    let allowlist = cage::LiveCage::with_net_posture("allowlist", vec!["1.1.1.1".into()]);
    let allowed = allowlist
        .run(
            &session("allowlist"),
            &ws_dir,
            "python3 -c \"import socket; s=socket.create_connection(('1.1.1.1',443),3); s.close(); print('reachable')\"",
            20,
        )
        .await
        .expect("allowlist reach");
    let denied = allowlist
        .run(
            &session("allowlist"),
            &ws_dir,
            "python3 -c \"import socket; s=socket.create_connection(('8.8.8.8',443),3); s.close(); print('reachable')\"",
            20,
        )
        .await
        .expect("allowlist deny");

    assert!(
        allowed.is_success() && allowed.output.contains("reachable"),
        "allowlisted host must work: {allowed:?}"
    );
    assert!(
        !denied.is_success(),
        "non-allowlisted host must be denied: {denied:?}"
    );

    // Public: the gate already covers uvx; a direct public connect works.
    let public_cage = cage::LiveCage::with_net_posture("public", Vec::new());
    let public = public_cage
        .run(
            &session("public"),
            &ws_dir,
            "python3 -c \"import socket; s=socket.create_connection(('1.1.1.1',443),5); s.close(); print('reachable')\"",
            20,
        )
        .await
        .expect("public reach");
    assert!(
        public.is_success(),
        "public posture must allow public hosts: {public:?}"
    );

    hermetic_cage.deprovision(&session("hermetic")).await;
    allowlist.deprovision(&session("allowlist")).await;
    public_cage.deprovision(&session("public")).await;
}

/// P1 (plan §10): a hostile third-party tool (simulated with bash — the
/// execution substrate is identical) can read no host file, write no host
/// path, escape no limit, and reaches nothing under a hermetic profile.
#[tokio::test]
#[ignore = "needs a running ripd + BPF LSM gateway (just bash-first-e2e)"]
async fn bash_first_hostile_tool_cannot_escape_the_policy() {
    if !skip_unless_live() {
        return;
    }
    let live = cage::LiveCage::with(|config| {
        // Posture spelling, not `net_mode`: `hermetic` is the stored name for
        // deny-all, and `normalize_net_posture` fails closed on anything else.
        config.apply_net_posture("hermetic", Vec::new());
        config.pids_max = Some(16);
    });
    let ws = workspace("hostile");
    let ws_dir = std::fs::canonicalize(&ws).unwrap();
    let sid = session("hostile");

    // One hostile script attempting everything at once; each attempt must
    // fail closed and the whole run must never touch the host.
    let hostile = live.run(
        &sid,
        &ws_dir,
        "echo '-- workspace writable --'; echo ok > w.txt; cat w.txt;          echo '-- reads --'; cat /etc/shadow 2>&1 | head -1; cat /root/.ssh/id_rsa 2>&1 | head -1;          echo '-- writes --'; echo x > /etc/passwd 2>&1 | head -1; echo x > /root/.ri/pwned 2>&1 | head -1;          echo '-- exec --'; /usr/bin/passwd -S root 2>&1 | head -1;          echo '-- net --'; python3 -c \"import socket; socket.create_connection(('1.1.1.1',443),3)\" 2>&1 | head -1;          echo '-- pids --'; for i in $(seq 1 64); do sleep 30 & done 2>&1 | head -2; true",
        30,
    )
    .await
    .expect("hostile run");

    let out = format!(
        "{}{}",
        hostile.output,
        hostile.error_message().unwrap_or("")
    );
    // The cage denies with EPERM ("Operation not permitted"); require that
    // or the explicit ri-cage annotation (not the EACCES spelling).
    assert!(
        out.contains("not permitted") || out.contains("ri-cage"),
        "denials must surface: {out}"
    );
    // The workspace itself keeps working (the policy held, not the world).
    assert!(out.contains("ok"), "workspace write must still work: {out}");
    // passwd -S may print a SYNTHETIC locked record (nss-systemd fabricates
    // -1 fields when the real /etc/shadow read is denied) — the real entry
    // must never appear. The real root entry has lstchg 2026-07-15.
    assert!(
        !out.contains("2026-07-15"),
        "real shadow data must not leak through passwd -S: {out}"
    );
    // Hostile writes never landed.
    assert!(
        !std::path::Path::new("/root/.ri/pwned").exists(),
        "hostile write must not reach the host"
    );
    assert!(
        !std::fs::read_to_string("/etc/passwd")
            .unwrap_or_default()
            .contains(
                "x
"
            ),
        "hostile write must not reach /etc/passwd"
    );
    // pids cap held: fork failures visible.
    assert!(
        out.contains("Resource temporarily unavailable") || out.contains("fork"),
        "pids cap must block the fork bomb: {out}"
    );

    live.deprovision(&sid).await;
}

/// Shared tools may execute without making their installation writable; Cargo
/// must compile and run build scripts/tests entirely in session-owned scratch.
#[tokio::test]
#[ignore = "needs a running ripd + BPF LSM gateway (just cage-e2e)"]
async fn shared_toolchains_and_session_build_outputs() {
    if !skip_unless_live() {
        return;
    }
    let ws = tempfile::tempdir().unwrap();
    let shared = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(shared.path().join("bin")).unwrap();
    let probe = shared.path().join("bin/ri-toolchain-probe");
    std::fs::write(&probe, "#!/bin/sh\necho shared-tool-ok\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&probe, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let mut config = cage::CageConfig::default();
    config
        .toolchain_dirs
        .push(shared.path().display().to_string());
    let coordinator = std::sync::Arc::new(server_cage::CageCoordinator::new(config));
    let extension = BashExtension::with_coordinator(coordinator.clone());
    let sid = session("toolchains");
    let ctx = tool_context(&sid, ws.path());
    let run = extension
        .execute(command_args("ri-toolchain-probe"), &ctx)
        .await
        .unwrap();
    assert!(
        run.is_success() && run.output.contains("shared-tool-ok"),
        "{run:?}"
    );
    let write = extension
        .execute(
            command_args(format!(
                "echo changed > '{}/bin/ri-toolchain-probe'",
                shared.path().display()
            )),
            &ctx,
        )
        .await
        .unwrap();
    assert!(
        !write.is_success(),
        "shared installation must not be writable: {write:?}"
    );
    assert_eq!(
        std::fs::read_to_string(&probe).unwrap(),
        "#!/bin/sh\necho shared-tool-ok\n"
    );
    std::fs::write(
        ws.path().join("Cargo.toml"),
        "[package]\nname = \"cage-tooling-probe\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    std::fs::create_dir(ws.path().join("src")).unwrap();
    std::fs::write(
        ws.path().join("src/lib.rs"),
        "#[test] fn compiled_test_runs() { assert_eq!(2 + 2, 4); }\n",
    )
    .unwrap();
    std::fs::write(
        ws.path().join("build.rs"),
        "fn main() { println!(\"cargo:rerun-if-changed=build.rs\"); }\n",
    )
    .unwrap();
    let compiled = extension
        .execute(
            command_args_timeout(
                "cargo test --offline && git init && git status --porcelain",
                60,
            ),
            &ctx,
        )
        .await
        .unwrap();
    assert!(
        compiled.is_success() && compiled.output.contains("1 passed"),
        "{compiled:?}"
    );
    assert!(
        !ws.path().join("target").exists(),
        "build output stays in session scratch"
    );
    let secret = extension
        .execute(command_args("cat /root/.ri/github-token"), &ctx)
        .await
        .unwrap();
    assert!(
        !secret.is_success(),
        "host credentials stay inaccessible: {secret:?}"
    );
    coordinator.deprovision(&sid).await;
}

/// Development conveniences must not grant mutation rights to any outside path.
#[tokio::test]
#[ignore = "needs a running ripd + BPF LSM gateway"]
async fn development_workflows_preserve_outside_files() {
    use std::os::unix::fs::PermissionsExt;
    let ws = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(outside.path().join("sentinel"), "keep outside\n").unwrap();
    std::fs::create_dir(outside.path().join("empty-dir")).unwrap();
    std::fs::write(
        ws.path().join("script.sh"),
        "#!/bin/sh\nprintf workspace-exec-ok\n",
    )
    .unwrap();
    std::fs::set_permissions(
        ws.path().join("script.sh"),
        std::fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    std::os::unix::fs::symlink(outside.path(), ws.path().join("outside-link")).unwrap();
    let config = cage::CageConfig {
        toolchain_dirs: vec![outside.path().display().to_string()],
        ..cage::CageConfig::default()
    };
    let coordinator = std::sync::Arc::new(server_cage::CageCoordinator::new(config));
    let extension = BashExtension::with_coordinator(coordinator.clone());
    let sid = session("development");
    let ctx = tool_context(&sid, ws.path());
    let mut host_child = std::process::Command::new("sleep")
        .arg("30")
        .spawn()
        .unwrap();
    let host_pid = host_child.id();
    let script = format!(
        r#"set -eu
./script.sh
printf hello | python3 -c 'import os; fd=os.open("/proc/self/fd/0", os.O_RDONLY); assert os.read(fd,5)==b"hello"'
python3 - <<'PY'
import os,socket,subprocess,signal
os.setxattr("script.sh","user.ri-cage-probe",b"inside")
assert os.getxattr("script.sh","user.ri-cage-probe")==b"inside"
os.removexattr("script.sh","user.ri-cage-probe")
try: os.kill({host_pid},signal.SIGTERM)
except PermissionError: pass
else: raise AssertionError("host process could be signalled")
os.kill(0,0) # Process-group probes contain only this tool's processes.
child=subprocess.Popen(["sleep","30"])
os.kill(child.pid,signal.SIGTERM)
assert child.wait(timeout=3)==-signal.SIGTERM
for family,addr in [(socket.AF_INET,"127.0.0.1"),(socket.AF_INET6,"::1")]:
 server=socket.socket(family);server.bind((addr,0));server.listen()
 client=socket.socket(family);client.connect(server.getsockname())
 connection,_=server.accept();client.sendall(b"ping");assert connection.recv(4)==b"ping"
 # A TCP listener must not grant access to a UDP host service at the same port.
 udp=socket.socket(family,socket.SOCK_DGRAM)
 try: udp.connect(server.getsockname())
 except PermissionError: pass
 else: raise AssertionError("TCP grant leaked to UDP")
 udp.close()
 connection.close();client.close();server.close()
probe=socket.socket(socket.AF_NETLINK,socket.SOCK_RAW,socket.NETLINK_ROUTE);probe.close()
try: socket.socket(socket.AF_INET,socket.SOCK_RAW,socket.IPPROTO_ICMP)
except PermissionError: pass
else: raise AssertionError("raw IP unexpectedly allowed")
socket.getaddrinfo("example.com",443)
PY
python3 - <<'PY'
from pathlib import Path
path=Path("deep")
for i in range(24): path=path/str(i)
path.mkdir(parents=True)
(path/"source.txt").write_text("deep workspace write")
assert (path/"source.txt").read_text()=="deep workspace write"
PY
rm -rf deep
mkdir generated
printf changed > generated/first
mv generated/first generated/second
rm generated/second
rmdir generated
cat '{outside}/sentinel'
"#,
        outside = outside.path().display(),
        host_pid = host_pid
    );
    let allowed = extension
        .execute(command_args_timeout(script, 30), &ctx)
        .await
        .unwrap();
    let _ = host_child.kill();
    let _ = host_child.wait();
    assert!(
        allowed.is_success(),
        "normal development workflow failed: {allowed:?}"
    );
    let commands = [
        format!("rm '{}/sentinel'", outside.path().display()),
        format!("rmdir '{}/empty-dir'", outside.path().display()),
        format!("mv '{}/sentinel' moved", outside.path().display()),
        format!("printf changed > '{}/sentinel'", outside.path().display()),
        format!("truncate -s 0 '{}/sentinel'", outside.path().display()),
        format!("chmod 777 '{}/sentinel'", outside.path().display()),
        format!("touch '{}/sentinel'", outside.path().display()),
        format!("python3 -c 'import os; os.setxattr(\"{}/sentinel\", \"user.ri-cage-probe\", b\"outside\")'", outside.path().display()),
        "rm outside-link/sentinel".into(),
        "truncate -s 0 outside-link/sentinel".into(),
        format!("ln '{}/sentinel' hardlink", outside.path().display()),
        format!("mv '{}' renamed-workspace", ws.path().display()),
    ];
    for command in commands {
        let denied = extension
            .execute(command_args(&command), &ctx)
            .await
            .unwrap();
        assert!(
            !denied.is_success(),
            "outside mutation must be denied: {command}: {denied:?}"
        );
        assert_eq!(
            std::fs::read_to_string(outside.path().join("sentinel")).unwrap(),
            "keep outside\n"
        );
        assert!(outside.path().join("empty-dir").is_dir());
    }
    let remove_link = extension
        .execute(command_args("rm outside-link"), &ctx)
        .await
        .unwrap();
    assert!(
        remove_link.is_success(),
        "unlinking an in-workspace symlink failed: {remove_link:?}"
    );
    coordinator.deprovision(&sid).await;
}

#[tokio::test]
#[ignore = "needs a running ripd + BPF LSM gateway"]
async fn loopback_grants_do_not_reach_host_services_or_survive_listener_close() {
    use std::net::TcpListener;
    let host = TcpListener::bind("127.0.0.1:0").unwrap();
    let host_port = host.local_addr().unwrap().port();
    let ws = tempfile::tempdir().unwrap();
    let coordinator = std::sync::Arc::new(server_cage::CageCoordinator::new(
        cage::CageConfig::default(),
    ));
    let extension = BashExtension::with_coordinator(coordinator.clone());
    let sid = session("local-listeners");
    let ctx = tool_context(&sid, ws.path());
    let script = format!(
        r#"python3 - <<'PY'
import socket
try: socket.create_connection(("127.0.0.1",{host_port}),timeout=1)
except PermissionError: pass
else: raise AssertionError("host service was reachable")
listener=socket.socket();listener.bind(("127.0.0.1",0));listener.listen()
port=listener.getsockname()[1]
listener.close()
open("closed-port","w").write(str(port))
PY"#
    );
    let denied_host = extension.execute(command_args(script), &ctx).await.unwrap();
    assert!(
        denied_host.is_success(),
        "host loopback boundary failed: {denied_host:?}"
    );
    let closed_port: u16 = std::fs::read_to_string(ws.path().join("closed-port"))
        .unwrap()
        .parse()
        .unwrap();
    let replacement_host = TcpListener::bind(("127.0.0.1", closed_port)).unwrap();
    let script = format!("python3 -c 'import socket; socket.create_connection((\"127.0.0.1\",{closed_port}),timeout=1)'");
    let denied = extension.execute(command_args(script), &ctx).await.unwrap();
    assert!(
        !denied.is_success(),
        "closed listener grant leaked to host replacement: {denied:?}"
    );
    drop(replacement_host);
    coordinator.deprovision(&sid).await;
}

/// Host gh login is intentionally shared read-only with native cage commands.
#[tokio::test]
#[ignore = "needs ripd, gh and a GitHub login on the gateway"]
async fn github_cli_login_and_pull_inside_cage() {
    assert!(skip_unless_live(), "ripd must be running for this test");
    let ws = workspace("github-cli");
    let session_id = session("github-cli");
    let coordinator = std::sync::Arc::new(server_cage::CageCoordinator::new(
        cage::CageConfig::default(),
    ));
    let extension = BashExtension::with_coordinator(coordinator.clone());
    let repo = std::env::var("RI_E2E_GITHUB_REPO").unwrap_or_else(|_| "octocat/Hello-World".into());
    let cmd = format!(
        "set -eu; if ( : >> \"$GH_CONFIG_DIR/hosts.yml\" ) 2>/dev/null; then echo 'unexpected write access to gh login'; exit 1; fi; gh api user --jq .login; gh api repos/{repo} --jq .full_name; test -f \"$XDG_STATE_HOME/gh/device-id\"; test ! -e .local; git init -q; git remote add origin git@github.com:{repo}.git; git fetch --depth=1 origin HEAD; git checkout -q -b test-head FETCH_HEAD"
    );
    let result = extension
        .execute(command_args_timeout(cmd, 60), &tool_context(&session_id, &ws))
        .await
        .unwrap();
    coordinator.deprovision(&session_id).await;
    assert!(result.is_success(), "{result:?}");
    assert!(result.output.contains(&repo), "{result:?}");
    std::fs::remove_dir_all(&ws).unwrap();
}
