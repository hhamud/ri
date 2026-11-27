//! Gateway integration tests: spawn a real `ripd`, provision sessions, and
//! assert kernel-level enforcement behavior.
//!
//! Prerequisites (auto-skipped when missing):
//! - root (eBPF loading + cgroup management)
//! - `bpf` in /sys/kernel/security/lsm (otherwise hooks never fire)
//!
//! Run explicitly on a gateway:
//!   just cage-integration
//! The harness resets BPF pins first (fresh programs per run); disable with
//! RI_CAGE_NO_PIN_RESET=1.

#![cfg(all(target_os = "linux", feature = "linux-ebpf"))]

use ri_cage::client::request;
use ri_cage::protocol::{Request, Response};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

fn tmp() -> PathBuf {
    std::env::temp_dir().join(format!("ri-cage-it-{}", std::process::id()))
}

fn kill_daemon() {
    let _ = Command::new("pkill").arg("ripd").status();
    std::thread::sleep(Duration::from_millis(300));
}

fn reset_pins() {
    if std::env::var("RI_CAGE_NO_PIN_RESET").is_ok() {
        return;
    }
    let _ = Command::new("rm")
        .args([
            "-f",
            "/sys/fs/bpf/ri-cage/links/file_open",
            "/sys/fs/bpf/ri-cage/links/bprm_check_security",
            "/sys/fs/bpf/ri-cage/links/socket_connect",
            "/sys/fs/bpf/ri-cage/links/socket_bind",
            "/sys/fs/bpf/ri-cage/links/socket_create",
            "/sys/fs/bpf/ri-cage/links/ptrace_access_check",
            "/sys/fs/bpf/ri-cage/links/task_kill",
            "/sys/fs/bpf/ri-cage/links/sb_mount",
            "/sys/fs/bpf/ri-cage/links/bpf",
            "/sys/fs/bpf/ri-cage/links/userns_create",
            "/sys/fs/bpf/ri-cage/links/inode_create",
            "/sys/fs/bpf/ri-cage/links/inode_mknod",
            "/sys/fs/bpf/ri-cage/links/inode_mkdir",
            "/sys/fs/bpf/ri-cage/links/inode_symlink",
            "/sys/fs/bpf/ri-cage/links/inode_unlink",
            "/sys/fs/bpf/ri-cage/links/inode_rmdir",
            "/sys/fs/bpf/ri-cage/links/inode_rename",
            "/sys/fs/bpf/ri-cage/links/inode_link",
            "/sys/fs/bpf/ri-cage/links/inode_setattr",
            "/sys/fs/bpf/ri-cage/links/path_mknod",
            "/sys/fs/bpf/ri-cage/links/path_mkdir",
            "/sys/fs/bpf/ri-cage/links/path_truncate",
            "/sys/fs/bpf/ri-cage/links/path_symlink",
            "/sys/fs/bpf/ri-cage/links/path_unlink",
            "/sys/fs/bpf/ri-cage/links/path_rmdir",
            "/sys/fs/bpf/ri-cage/links/path_rename",
            "/sys/fs/bpf/ri-cage/links/path_link",
            "/sys/fs/bpf/ri-cage/links/tp_sched_process_fork",
            "/sys/fs/bpf/ri-cage/links/tp_sched_process_exit",
            "/sys/fs/bpf/AUDIT",
            "/sys/fs/bpf/SESSIONS",
            "/sys/fs/bpf/PATHS",
            "/sys/fs/bpf/NETS",
            "/sys/fs/bpf/PID_CAGE",
        ])
        .status();
}

struct Ctx {
    socket: PathBuf,
    audit_dir: PathBuf,
    daemon: std::process::Child,
    _dir: tempfile::TempDir,
    /// Held for the test's whole lifetime so sibling tests never start
    /// (and never pkill this test's daemon).
    _guard: std::sync::MutexGuard<'static, ()>,
}

fn policy_toml(session: &str, workspace: &Path, extra_fs: &str) -> String {
    format!(
        r#"
version = 1
session = "{session}"
default_deny = true

[[fs]]
path = "{ws}"
mode = {{ read = true, write = true, exec = false }}

[[fs]]
path = "/usr"
mode = {{ read = true, exec = true }}

[[fs]]
path = "/bin"
mode = {{ read = true, exec = true }}

[[fs]]
path = "/lib"
mode = {{ read = true, exec = true }}

[[fs]]
path = "/lib64"
mode = {{ read = true, exec = true }}

[[fs]]
path = "/etc"
mode = {{ read = true, exec = false }}

[[fs]]
path = "/proc"
mode = {{ read = true, exec = false }}

[[fs]]
path = "/dev/null"
mode = {{ read = true, write = true, exec = false }}

[[fs]]
path = "/etc/shadow"
mode = {{}}

{extra_fs}

[net]
mode = "allow_public"

[exec]
mode = "allow_dirs"
dirs = ["/usr", "/bin"]

[flags]
bind_loopback = true
"#,
        ws = workspace.display()
    )
}

fn provision(ctx: &Ctx, session: &str, workspace: &Path, extra_fs: &str) {
    let toml = policy_toml(session, workspace, extra_fs);
    match request(
        &ctx.socket,
        &Request::Provision {
            session_id: session.to_string(),
            uid: 0,
            gid: 0,
            policy_toml: toml,
            timeout_secs: 20,
        },
    )
    .expect("provision request")
    {
        Response::Ok { .. } => {}
        other => panic!("provision {session} failed: {other:?}"),
    }
}

#[derive(Debug)]
struct Run {
    exit: Option<i32>,
    stdout: String,
    stderr: String,
    killed: bool,
}

fn run(ctx: &Ctx, session: &str, cmd: &str, timeout: u64) -> Run {
    match request(
        &ctx.socket,
        &Request::Spawn {
            session_id: session.to_string(),
            command: cmd.to_string(),
            timeout_secs: timeout,
            cwd: None,
            tool: None,
        },
    )
    .expect("spawn request")
    {
        Response::Spawn {
            exit_code,
            stdout,
            stderr,
            killed,
        } => Run {
            exit: exit_code,
            stdout,
            stderr,
            killed,
        },
        other => panic!("spawn failed: {other:?}"),
    }
}

fn denied(r: &Run) -> bool {
    r.exit != Some(0)
        || r.stderr.contains("not permitted")
        || r.stderr.contains("Permission denied")
}

fn enforcement_probe(ctx: &Ctx, session: &str, workspace: &Path) -> bool {
    provision(ctx, session, workspace, "");
    let r = run(ctx, session, "cat /etc/shadow", 10);
    // If the hooks aren't live, /etc/shadow is readable (we run as root).
    !(r.exit == Some(0) && (r.stdout.contains("root:") || r.stdout.contains("$y$")))
}

/// All tests in this file manipulate one kernel-side cage (pinned
/// programs/maps + a single ripd). Serialize them: parallel execution
/// would kill each other's daemons mid-test.
static TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn start_ctx() -> Option<Ctx> {
    let guard = match TEST_LOCK.lock() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    };
    if unsafe { libc::geteuid() } != 0 {
        eprintln!("SKIP: integration tests need root");
        return None;
    }
    let lsm = std::fs::read_to_string("/sys/kernel/security/lsm").unwrap_or_default();
    if !lsm.split(',').any(|x| x.trim() == "bpf") {
        eprintln!(
            "SKIP: `bpf` not in active LSM list ({lsm:?}); add lsm=...,bpf to the kernel cmdline"
        );
        return None;
    }
    kill_daemon();
    reset_pins();

    let dir = tempfile::tempdir().expect("tempdir");
    let socket = dir.path().join("ripd.sock");
    let audit_dir = dir.path().join("audit");
    std::fs::create_dir_all(&audit_dir).unwrap();

    let daemon = Command::new(env!("CARGO_BIN_EXE_ripd"))
        .args([
            "--socket",
            socket.to_str().unwrap(),
            "serve",
            "--audit-dir",
            audit_dir.to_str().unwrap(),
        ])
        .spawn()
        .expect("spawn ripd");
    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline {
        if socket.exists() {
            return Some(Ctx {
                socket,
                audit_dir,
                daemon,
                _dir: dir,
                _guard: guard,
            });
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    panic!("ripd did not come up");
}

impl Drop for Ctx {
    fn drop(&mut self) {
        let _ = self.daemon.kill();
        kill_daemon();
    }
}

#[test]
fn gateway_enforcement_matrix() {
    let Some(ctx) = start_ctx() else { return };
    let ws_a = tmp().join("ws-a");
    std::fs::create_dir_all(&ws_a).unwrap();

    provision(&ctx, "it-a", &ws_a, "");
    if !enforcement_probe(&ctx, "it-probe", &ws_a) {
        eprintln!("SKIP: BPF LSM hooks do not fire on this kernel");
        return;
    }

    // 1. Allowed read of a policy-permitted file.
    let r = run(&ctx, "it-a", "cat /etc/hostname", 10);
    assert_eq!(r.exit, Some(0), "hostname read should be allowed: {r:?}");

    // 2. Denied read of an explicitly-denied file.
    let r = run(&ctx, "it-a", "cat /etc/shadow", 10);
    assert!(denied(&r), "shadow read should be denied: {r:?}");

    // 3. Denied creation via touch (covers the utimensat(NULL) fallback).
    let r = run(&ctx, "it-a", "touch /etc/ri-cage-it-probe", 10);
    assert!(denied(&r), "touch /etc should be denied: {r:?}");
    assert!(!Path::new("/etc/ri-cage-it-probe").exists());

    // 4. Denied mkdir outside the workspace.
    let r = run(&ctx, "it-a", "mkdir /etc/ri-cage-it-dir", 10);
    assert!(denied(&r), "mkdir /etc should be denied: {r:?}");

    // 5. Allowed create + write inside the workspace.
    let out = ws_a.join("ws-out.txt");
    let r = run(
        &ctx,
        "it-a",
        &format!("echo data > {} && cat {}", out.display(), out.display()),
        10,
    );
    assert_eq!(r.exit, Some(0), "workspace write should be allowed: {r:?}");
    assert!(r.stdout.contains("data"));

    // 6. Denied exec of a workspace script (exec dirs = /usr,/bin only).
    let script = ws_a.join("x.sh");
    let r = run(
        &ctx,
        "it-a",
        &format!(
            "printf '#!/bin/sh\\necho bad\\n' > {} && chmod +x {} && {}",
            script.display(),
            script.display(),
            script.display()
        ),
        10,
    );
    assert!(denied(&r), "workspace exec should be denied: {r:?}");

    // 7. Allowed exec inside exec dirs.
    let r = run(&ctx, "it-a", "/bin/echo allowed-exec", 10);
    assert_eq!(r.exit, Some(0));
    assert!(r.stdout.contains("allowed-exec"));

    // 8. Denied connect to a private IP.
    let r = run(
        &ctx,
        "it-a",
        "python3 -c 'import socket; s=socket.socket(); s.settimeout(3); s.connect((\"10.0.0.1\", 80))'",
        10,
    );
    assert!(denied(&r), "private-IP connect should be denied: {r:?}");

    // 9. Allowed public HTTPS.
    let r = run(
        &ctx,
        "it-a",
        "curl -s -m 8 https://1.1.1.1/cdn-cgi/trace | head -2",
        15,
    );
    assert_eq!(r.exit, Some(0), "public HTTPS should be allowed: {r:?}");

    // 10. bpf() denied from inside the cage.
    let r = run(
        &ctx,
        "it-a",
        "python3 -c 'import ctypes; l=ctypes.CDLL(None); print(l.syscall(321))'",
        10,
    );
    assert!(r.stdout.contains("-1"), "bpf() should fail: {r:?}");

    // 11. Audit trail contains the shadow denial with the resolved path.
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut found = false;
    while Instant::now() < deadline {
        if let Ok(entries) = std::fs::read_dir(&ctx.audit_dir) {
            for e in entries.flatten() {
                let p = e.path();
                if p.extension().map(|x| x == "jsonl").unwrap_or(false) {
                    if let Ok(s) = std::fs::read_to_string(&p) {
                        if s.contains("\"hook\":\"file_open\"") && s.contains("/etc/shadow") {
                            found = true;
                        }
                    }
                }
            }
        }
        if found {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(
        found,
        "audit log should contain the /etc/shadow file_open denial"
    );
}

#[test]
fn gateway_policy_narrowing_hot_swap() {
    let Some(ctx) = start_ctx() else { return };
    let ws = tmp().join("ws-narrow");
    std::fs::create_dir_all(&ws).unwrap();
    provision(&ctx, "it-narrow", &ws, "");

    let f1 = ws.join("out.txt");
    let r = run(
        &ctx,
        "it-narrow",
        &format!("echo x > {} && cat {}", f1.display(), f1.display()),
        10,
    );
    assert_eq!(r.exit, Some(0), "write should be allowed initially: {r:?}");

    // Narrow: workspace becomes read-only.
    let toml = policy_toml("it-narrow", &ws, "").replace(
        "mode = { read = true, write = true, exec = false }",
        "mode = { read = true, write = false, exec = false }",
    );
    match request(
        &ctx.socket,
        &Request::PushPolicy {
            session_id: "it-narrow".into(),
            policy_toml: toml,
        },
    )
    .expect("push-policy")
    {
        Response::Ok { .. } => {}
        other => panic!("push failed: {other:?}"),
    }

    let f2 = ws.join("out2.txt");
    let r = run(&ctx, "it-narrow", &format!("echo y > {}", f2.display()), 10);
    assert!(denied(&r), "write should be denied after narrowing: {r:?}");

    // Widen back.
    let toml = policy_toml("it-narrow", &ws, "");
    let _ = request(
        &ctx.socket,
        &Request::PushPolicy {
            session_id: "it-narrow".into(),
            policy_toml: toml,
        },
    )
    .expect("push-policy");
    let f3 = ws.join("out3.txt");
    let r = run(
        &ctx,
        "it-narrow",
        &format!("echo z > {} && cat {}", f3.display(), f3.display()),
        10,
    );
    assert_eq!(
        r.exit,
        Some(0),
        "write should be allowed after widening: {r:?}"
    );
}

#[test]
fn gateway_session_isolation() {
    let Some(ctx) = start_ctx() else { return };
    let ws_a = tmp().join("iso-a");
    let ws_b = tmp().join("iso-b");
    std::fs::create_dir_all(&ws_a).unwrap();
    std::fs::create_dir_all(&ws_b).unwrap();
    provision(&ctx, "iso-a", &ws_a, "");
    provision(&ctx, "iso-b", &ws_b, "");

    // A drops a secret in its workspace.
    let secret = ws_a.join("secret.txt");
    let r = run(
        &ctx,
        "iso-a",
        &format!("echo topsecret > {}", secret.display()),
        10,
    );
    assert_eq!(r.exit, Some(0));
    let secret_path = ws_a.join("secret.txt");

    // B cannot read A's workspace (blind by default).
    let r = run(&ctx, "iso-b", &format!("cat {}", secret_path.display()), 10);
    assert!(denied(&r), "cross-session read should be denied: {r:?}");

    // B cannot create files in A's workspace.
    let r = run(
        &ctx,
        "iso-b",
        &format!("touch {}", ws_a.join("planted.txt").display()),
        10,
    );
    assert!(denied(&r), "cross-session create should be denied: {r:?}");
    assert!(!ws_a.join("planted.txt").exists());

    // Cross-session signals: B cannot kill A's process.
    let spawned = std::thread::spawn({
        let ctx_socket = ctx.socket.clone();
        move || {
            let _ = request(
                &ctx_socket,
                &Request::Spawn {
                    session_id: "iso-a".into(),
                    command: "sleep 30".into(),
                    timeout_secs: 40,
                    cwd: None,
                    tool: None,
                },
            );
        }
    });
    // Wait for the sleep to appear in A's cgroup.
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut target_pid = 0;
    while Instant::now() < deadline {
        if let Response::Status { sessions } =
            request(&ctx.socket, &Request::Status).expect("status")
        {
            if let Some(s) = sessions.iter().find(|s| s.session_id == "iso-a") {
                if let Some(pid) = s.pids.iter().find(|p| **p != 0) {
                    target_pid = *pid;
                    break;
                }
            }
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(target_pid > 0, "A's sleep process should be running");
    let r = run(&ctx, "iso-b", &format!("kill -9 {target_pid}"), 10);
    assert!(denied(&r), "cross-session kill should be denied: {r:?}");

    // Cleanup: kill A's session cgroup via the daemon (not via B).
    match request(
        &ctx.socket,
        &Request::Kill {
            session_id: "iso-a".into(),
        },
    ) {
        Ok(Response::Ok { .. }) => {}
        other => panic!("kill session failed: {other:?}"),
    }
    let _ = spawned.join();
}

#[test]
fn gateway_spawn_cwd_is_honored() {
    let Some(ctx) = start_ctx() else { return };
    let ws = tmp().join("ws-cwd");
    std::fs::create_dir_all(&ws).unwrap();
    provision(&ctx, "it-cwd", &ws, "");

    // Spawn with an explicit cwd: pwd must resolve to the workspace.
    match request(
        &ctx.socket,
        &Request::Spawn {
            session_id: "it-cwd".into(),
            command: "pwd".into(),
            timeout_secs: 10,
            cwd: Some(ws.display().to_string()),
            tool: None,
        },
    )
    .expect("spawn with cwd")
    {
        Response::Spawn {
            exit_code, stdout, ..
        } => {
            assert_eq!(exit_code, Some(0));
            assert_eq!(
                stdout.trim(),
                ws.canonicalize().unwrap().display().to_string()
            );
        }
        other => panic!("spawn failed: {other:?}"),
    }

    // Legacy spawn without cwd still works (daemon cwd).
    match request(
        &ctx.socket,
        &Request::Spawn {
            session_id: "it-cwd".into(),
            command: "echo legacy".into(),
            timeout_secs: 10,
            cwd: None,
            tool: None,
        },
    )
    .expect("spawn without cwd")
    {
        Response::Spawn {
            exit_code, stdout, ..
        } => {
            assert_eq!(exit_code, Some(0));
            assert!(stdout.contains("legacy"));
        }
        other => panic!("spawn failed: {other:?}"),
    }
}

#[test]
fn gateway_timeout_and_limits() {
    let Some(ctx) = start_ctx() else { return };
    let ws = tmp().join("ws-limits");
    std::fs::create_dir_all(&ws).unwrap();
    // Policy with a pids limit.
    let toml =
        policy_toml("it-limits", &ws, "").replace("[flags]", "[limits]\npids_max = 16\n\n[flags]");
    match request(
        &ctx.socket,
        &Request::Provision {
            session_id: "it-limits".into(),
            uid: 0,
            gid: 0,
            policy_toml: toml,
            timeout_secs: 20,
        },
    )
    .expect("provision")
    {
        Response::Ok { .. } => {}
        other => panic!("provision failed: {other:?}"),
    }

    // pids.max was applied to the cgroup.
    let cg = "/sys/fs/cgroup/ri.slice/ri.user.0/ri.session.it-limits/pids.max";
    let v = std::fs::read_to_string(cg).unwrap_or_default();
    assert_eq!(v.trim(), "16", "pids.max not applied: {v:?}");

    // Timeout kills the cgroup.
    let r = run(&ctx, "it-limits", "sleep 30", 2);
    assert!(r.killed, "expected timeout kill: {r:?}");
}
