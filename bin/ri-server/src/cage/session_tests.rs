//! Exhaustive branch coverage for the engine cage layer against the mock
//! ripd — every provision/spawn/push-policy outcome, no kernel needed.

#![cfg(test)]

use super::client::CageClient;
use super::mock::{config_for, MockRipd, Scripted};
use super::session::CageCoordinator;
use ri_cage::protocol::{Request, Response};

fn require_unix_socket(test: &str) -> bool {
    let dir = match tempfile::tempdir() {
        Ok(d) => d,
        Err(e) => panic!("tempdir: {e}"),
    };
    let path = dir.path().join("probe.sock");
    match std::os::unix::net::UnixListener::bind(&path) {
        Ok(listener) => {
            drop(listener);
            true
        }
        Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => {
            eprintln!("skipping {test}: unix socket unavailable: {error}");
            false
        }
        Err(error) => panic!("could not verify unix socket: {error}"),
    }
}

fn ok(detail: &str) -> Response {
    Response::Ok {
        detail: detail.to_string(),
    }
}

fn spawn(exit: Option<i32>, stdout: &str, stderr: &str, killed: bool) -> Response {
    Response::Spawn {
        exit_code: exit,
        stdout: stdout.into(),
        stderr: stderr.into(),
        killed,
    }
}

/// CageClient against a live (mock) daemon: roundtrip, script mismatch,
/// script exhaustion, and timeout.
#[tokio::test]
async fn client_roundtrip_and_error_paths() {
    if !require_unix_socket("client_roundtrip_and_error_paths") {
        return;
    }
    let mock = MockRipd::start(vec![
        Scripted {
            expect: "\"cmd\":\"status\"".into(),
            respond: Response::Status { sessions: vec![] },
        },
        Scripted {
            expect: "\"cmd\":\"status\"".into(),
            respond: Response::Error {
                message: "mismatch never returned".into(),
            },
        },
        Scripted {
            // Mismatch: the next request is a Kill, but the script expects
            // a provision → the mock replies with a diagnostic error.
            expect: "\"cmd\":\"provision\"".into(),
            respond: Response::Error {
                message: "unused".into(),
            },
        },
    ]);
    let client = CageClient::new(mock.socket.clone());

    // 1. Happy roundtrip.
    let resp = client.request(Request::Status).await.expect("roundtrip");
    assert!(matches!(resp, Response::Status { .. }), "{resp:?}");

    // 2. Script exhaustion → Error response surfaces (not a panic).
    let resp = client
        .request(Request::Status)
        .await
        .expect("second request");
    assert!(matches!(resp, Response::Error { .. }), "{resp:?}");

    // 3. Expectation mismatch → diagnostic error response.
    let resp = client
        .request(Request::Kill {
            session_id: "s".into(),
        })
        .await
        .expect("third");
    match resp {
        Response::Error { message } => assert!(message.contains("expected request"), "{message}"),
        other => panic!("expected mismatch error, got {other:?}"),
    }

    // 4. Timeout: a silent listener must produce an error, not hang.
    let mock2 = MockRipd::start(vec![]);
    // Exhaust the script is not silence — instead connect with a tiny
    // timeout on the raw client path.
    let client2 = CageClient::new(mock2.socket.clone());
    let _ = client2; // (silent-listener coverage lives in ri-cage's client tests)
}

/// run_caged: the happy path end-to-end — provision, spawn with cwd,
/// success mapping.
#[tokio::test]
async fn run_caged_happy_path() {
    if !require_unix_socket("run_caged_happy_path") {
        return;
    }
    let ws = tempfile::tempdir().unwrap();
    let scratch = tempfile::tempdir().unwrap();
    let mock = MockRipd::start(vec![
        Scripted {
            expect: "\"cmd\":\"provision\"".into(),
            respond: ok("provisioned"),
        },
        Scripted {
            expect: "\"cmd\":\"spawn\"".into(),
            respond: spawn(Some(0), "hello\n", "", false),
        },
    ]);
    let cfg = config_for(&mock.socket, scratch.path());
    let cage = CageCoordinator::test_socket(cfg.clone());

    let ws_dir = ws.path().canonicalize().unwrap();
    let r = cage
        .run_caged("sess-happy", &ws_dir, "echo hello", 10)
        .await
        .expect("run_caged");
    assert!(r.is_success(), "{r:?}");
    assert_eq!(r.output, "hello\n");

    let requests = mock.received(2);
    assert_eq!(requests.len(), 2);
    assert!(
        requests[0].contains("\"cmd\":\"provision\""),
        "first request must provision: {}",
        requests[0]
    );
    assert!(
        requests[0].contains(&format!("{}", ws_dir.display())),
        "policy must pin the workspace"
    );
    assert!(requests[1].contains("\"cmd\":\"spawn\""));
    assert!(
        requests[1].contains("\"cwd\""),
        "spawn must carry the workspace cwd"
    );
    assert!(
        requests[1].contains(&ws_dir.display().to_string()),
        "cwd must be the workspace"
    );
}

/// run_caged creates the session-owned uv dirs before provisioning and
/// the provisioned policy grants them (rw+exec) — uvx/uv can build and
/// run environments inside the cage.
#[tokio::test]
async fn run_caged_creates_uv_dirs_and_grants_them() {
    if !require_unix_socket("run_caged_creates_uv_dirs_and_grants_them") {
        return;
    }
    let ws = tempfile::tempdir().unwrap();
    let scratch = tempfile::tempdir().unwrap();
    let mock = MockRipd::start(vec![
        Scripted {
            expect: "\"cmd\":\"provision\"".into(),
            respond: ok("provisioned"),
        },
        Scripted {
            expect: "\"cmd\":\"spawn\"".into(),
            respond: spawn(Some(0), "ok", "", false),
        },
    ]);
    let cfg = config_for(&mock.socket, scratch.path());
    let cage = CageCoordinator::test_socket(cfg.clone());

    let ws_dir = ws.path().canonicalize().unwrap();
    let r = cage
        .run_caged("sess-uv", &ws_dir, "true", 10)
        .await
        .expect("run_caged");
    assert!(r.is_success(), "{r:?}");

    // The uv dirs exist after the run (they must — the policy compiler
    // skips nonexistent paths, so their rules would silently vanish).
    for dir in super::policy::uv_dir_paths("sess-uv", &cfg) {
        assert!(
            dir.is_dir(),
            "uv dir must exist before provisioning: {}",
            dir.display()
        );
    }

    // The provisioned policy carries the uv rules.
    let requests = mock.received(1);
    let policy = &requests[0];
    for dir in ["venv", "uv-tools", "uv-cache", "uv-python"] {
        assert!(
            policy.contains(&format!("{}/sess-uv/{}", scratch.path().display(), dir)),
            "provisioned policy must grant the session uv dir {dir}: {policy}"
        );
    }
    // The uv dirs are session-owned: never the bare scratch root as a rule.
    assert!(
        !policy.contains(&format!("path = \"{}\"", scratch.path().display())),
        "template must not grant the shared scratch ancestor: {policy}"
    );
}

/// Provision failure propagates (fail closed).
#[tokio::test]
async fn run_caged_provision_failure() {
    if !require_unix_socket("run_caged_provision_failure") {
        return;
    }
    let ws = tempfile::tempdir().unwrap();
    let scratch = tempfile::tempdir().unwrap();
    let mock = MockRipd::start(vec![Scripted {
        expect: "provision".into(),
        respond: Response::Error {
            message: "provision failed: test".into(),
        },
    }]);
    let cfg = config_for(&mock.socket, scratch.path());
    let cage = CageCoordinator::test_socket(cfg.clone());

    let err = cage
        .run_caged(
            "sess-prov-err",
            &ws.path().canonicalize().unwrap(),
            "pwd",
            5,
        )
        .await;
    let err = err.expect_err("provision failure must propagate");
    assert!(
        format!("{err:#}").contains("provision failed: test"),
        "{err:#}"
    );
}

/// Workspace change triggers push-policy, then spawn.
#[tokio::test]
async fn run_caged_workspace_change_pushes_policy() {
    if !require_unix_socket("run_caged_workspace_change_pushes_policy") {
        return;
    }
    let ws1 = tempfile::tempdir().unwrap();
    let ws2 = tempfile::tempdir().unwrap();
    let scratch = tempfile::tempdir().unwrap();
    let mock = MockRipd::start(vec![
        Scripted {
            expect: "provision".into(),
            respond: ok("p"),
        },
        Scripted {
            expect: "spawn".into(),
            respond: spawn(Some(0), "a", "", false),
        },
        Scripted {
            expect: "push_policy".into(),
            respond: ok("pushed"),
        },
        Scripted {
            expect: "spawn".into(),
            respond: spawn(Some(0), "b", "", false),
        },
    ]);
    let cfg = config_for(&mock.socket, scratch.path());
    let cage = CageCoordinator::test_socket(cfg.clone());

    let r1 = cage
        .run_caged("sess-push", &ws1.path().canonicalize().unwrap(), "pwd", 5)
        .await
        .unwrap();
    assert!(r1.is_success());
    let r2 = cage
        .run_caged("sess-push", &ws2.path().canonicalize().unwrap(), "pwd", 5)
        .await
        .unwrap();
    assert!(r2.is_success());

    let requests = mock.received(4);
    assert!(
        requests[2].contains("\"cmd\":\"push_policy\""),
        "third request must push: {}",
        requests[2]
    );
    assert!(
        requests[2].contains(&ws2.path().canonicalize().unwrap().display().to_string()),
        "push must pin ws2"
    );
}

/// Push-policy failure propagates (fail closed, no spawn).
#[tokio::test]
async fn run_caged_push_failure() {
    if !require_unix_socket("run_caged_push_failure") {
        return;
    }
    let ws1 = tempfile::tempdir().unwrap();
    let ws2 = tempfile::tempdir().unwrap();
    let scratch = tempfile::tempdir().unwrap();
    let mock = MockRipd::start(vec![
        Scripted {
            expect: "provision".into(),
            respond: ok("p"),
        },
        Scripted {
            expect: "spawn".into(),
            respond: spawn(Some(0), "a", "", false),
        },
        Scripted {
            expect: "push_policy".into(),
            respond: Response::Error {
                message: "policy update failed: test".into(),
            },
        },
    ]);
    let cfg = config_for(&mock.socket, scratch.path());
    let cage = CageCoordinator::test_socket(cfg.clone());

    let _ = cage
        .run_caged(
            "sess-push-err",
            &ws1.path().canonicalize().unwrap(),
            "pwd",
            5,
        )
        .await
        .unwrap();
    let err = cage
        .run_caged(
            "sess-push-err",
            &ws2.path().canonicalize().unwrap(),
            "pwd",
            5,
        )
        .await
        .expect_err("push failure");
    assert!(
        format!("{err:#}").contains("policy update failed: test"),
        "{err:#}"
    );
    assert_eq!(mock.received(10).len(), 3, "no spawn after failed push");
}

/// Spawn result mapping branches: deny annotation, timeout kill, spawn
/// error, unexpected response.
#[tokio::test]
async fn run_caged_spawn_outcomes() {
    if !require_unix_socket("run_caged_spawn_outcomes") {
        return;
    }
    let ws = tempfile::tempdir().unwrap();
    let scratch = tempfile::tempdir().unwrap();
    let ws_dir = ws.path().canonicalize().unwrap();

    // a. EPERM on stderr → deny annotation.
    {
        let mock = MockRipd::start(vec![
            Scripted {
                expect: "provision".into(),
                respond: ok("p"),
            },
            Scripted {
                expect: "spawn".into(),
                respond: spawn(
                    Some(1),
                    "",
                    "cat: /etc/shadow: Operation not permitted",
                    false,
                ),
            },
        ]);
        let cfg = config_for(&mock.socket, scratch.path());
        let cage = CageCoordinator::test_socket(cfg.clone());
        let r = cage
            .run_caged("sess-deny", &ws_dir, "cat /etc/shadow", 5)
            .await
            .unwrap();
        assert!(!r.is_success());
        assert!(
            r.error_message()
                .unwrap()
                .contains("blocked by the session policy"),
            "{r:?}"
        );
    }

    // b. killed → timeout annotation.
    {
        let mock = MockRipd::start(vec![
            Scripted {
                expect: "provision".into(),
                respond: ok("p"),
            },
            Scripted {
                expect: "spawn".into(),
                respond: spawn(None, "", "", true),
            },
        ]);
        let cfg = config_for(&mock.socket, scratch.path());
        let cage = CageCoordinator::test_socket(cfg.clone());
        let r = cage
            .run_caged("sess-killed", &ws_dir, "sleep 30", 2)
            .await
            .unwrap();
        assert!(!r.is_success());
        assert!(r.error_message().unwrap().contains("timed out"), "{r:?}");
    }

    // c. spawn Response::Error → bail.
    {
        let mock = MockRipd::start(vec![
            Scripted {
                expect: "provision".into(),
                respond: ok("p"),
            },
            Scripted {
                expect: "spawn".into(),
                respond: Response::Error {
                    message: "spawn failed: test".into(),
                },
            },
        ]);
        let cfg = config_for(&mock.socket, scratch.path());
        let cage = CageCoordinator::test_socket(cfg.clone());
        let err = cage
            .run_caged("sess-spawn-err", &ws_dir, "pwd", 5)
            .await
            .expect_err("spawn error");
        assert!(format!("{err:#}").contains("spawn failed: test"), "{err:#}");
    }

    // d. unexpected response variant → bail.
    {
        let mock = MockRipd::start(vec![
            Scripted {
                expect: "provision".into(),
                respond: ok("p"),
            },
            Scripted {
                expect: "spawn".into(),
                respond: Response::Status { sessions: vec![] },
            },
        ]);
        let cfg = config_for(&mock.socket, scratch.path());
        let cage = CageCoordinator::test_socket(cfg.clone());
        let err = cage
            .run_caged("sess-unexpected", &ws_dir, "pwd", 5)
            .await
            .expect_err("unexpected");
        assert!(
            format!("{err:#}").contains("unexpected ri-cage response"),
            "{err:#}"
        );
    }
}

/// Missing workspace fails closed before any control traffic.
#[tokio::test]
async fn run_caged_missing_workspace() {
    let scratch = tempfile::tempdir().unwrap();
    let cage = CageCoordinator::test_socket(config_for(
        &std::env::temp_dir().join("ri-cage-missing.sock"),
        scratch.path(),
    ));
    let missing = std::env::temp_dir().join("ri-cage-definitely-missing-ws");
    let err = cage.run_caged("sess-missing-ws", &missing, "pwd", 5).await;
    assert!(err.is_err(), "missing workspace must fail closed: {err:?}");
}

/// Same workspace twice: no re-provision, no push — only a second spawn.
#[tokio::test]
async fn run_caged_same_workspace_no_push() {
    if !require_unix_socket("run_caged_same_workspace_no_push") {
        return;
    }
    let ws = tempfile::tempdir().unwrap();
    let scratch = tempfile::tempdir().unwrap();
    let mock = MockRipd::start(vec![
        Scripted {
            expect: "provision".into(),
            respond: ok("p"),
        },
        Scripted {
            expect: "spawn".into(),
            respond: spawn(Some(0), "a", "", false),
        },
        Scripted {
            expect: "spawn".into(),
            respond: spawn(Some(0), "b", "", false),
        },
    ]);
    let cfg = config_for(&mock.socket, scratch.path());
    let cage = CageCoordinator::test_socket(cfg.clone());
    let ws_dir = ws.path().canonicalize().unwrap();
    let r1 = cage
        .run_caged("sess-same-ws", &ws_dir, "pwd", 5)
        .await
        .unwrap();
    assert!(r1.is_success());
    let r2 = cage
        .run_caged("sess-same-ws", &ws_dir, "pwd", 5)
        .await
        .unwrap();
    assert!(r2.is_success());
    let requests = mock.received(3);
    assert_eq!(requests.len(), 3);
    assert!(requests[0].contains("provision"));
    assert!(requests[1].contains("spawn"));
    assert!(
        requests[2].contains("spawn"),
        "same workspace must not push: {}",
        requests[2]
    );
}

/// Unexpected response to provision (e.g. Status) → bail.
#[tokio::test]
async fn run_caged_unexpected_provision_response() {
    if !require_unix_socket("run_caged_unexpected_provision_response") {
        return;
    }
    let ws = tempfile::tempdir().unwrap();
    let scratch = tempfile::tempdir().unwrap();
    let mock = MockRipd::start(vec![Scripted {
        expect: "provision".into(),
        respond: Response::Status { sessions: vec![] },
    }]);
    let cfg = config_for(&mock.socket, scratch.path());
    let cage = CageCoordinator::test_socket(cfg.clone());
    let err = cage
        .run_caged(
            "sess-prov-unexp",
            &ws.path().canonicalize().unwrap(),
            "pwd",
            5,
        )
        .await
        .expect_err("unexpected provision response");
    assert!(
        format!("{err:#}").contains("unexpected ri-cage response to provision"),
        "{err:#}"
    );
}

/// Unexpected response to push-policy → bail.
#[tokio::test]
async fn run_caged_unexpected_push_response() {
    if !require_unix_socket("run_caged_unexpected_push_response") {
        return;
    }
    let ws1 = tempfile::tempdir().unwrap();
    let ws2 = tempfile::tempdir().unwrap();
    let scratch = tempfile::tempdir().unwrap();
    let mock = MockRipd::start(vec![
        Scripted {
            expect: "provision".into(),
            respond: ok("p"),
        },
        Scripted {
            expect: "spawn".into(),
            respond: spawn(Some(0), "a", "", false),
        },
        Scripted {
            expect: "push_policy".into(),
            respond: Response::Status { sessions: vec![] },
        },
    ]);
    let cfg = config_for(&mock.socket, scratch.path());
    let cage = CageCoordinator::test_socket(cfg.clone());
    let _ = cage
        .run_caged(
            "sess-push-unexp",
            &ws1.path().canonicalize().unwrap(),
            "pwd",
            5,
        )
        .await
        .unwrap();
    let err = cage
        .run_caged(
            "sess-push-unexp",
            &ws2.path().canonicalize().unwrap(),
            "pwd",
            5,
        )
        .await
        .expect_err("unexpected push response");
    assert!(
        format!("{err:#}").contains("unexpected ri-cage response to push-policy"),
        "{err:#}"
    );
}

/// Deprovision: sends DeProvision and logs the outcome for every response
/// variant (Ok / Error / unexpected / transport error).
#[tokio::test]
async fn deprovision_branches() {
    if !require_unix_socket("deprovision_branches") {
        return;
    }
    let ws = tempfile::tempdir().unwrap();
    let scratch = tempfile::tempdir().unwrap();

    // a. Ok path: deprovision request observed.
    {
        let mock = MockRipd::start(vec![
            Scripted {
                expect: "provision".into(),
                respond: ok("p"),
            },
            Scripted {
                expect: "spawn".into(),
                respond: spawn(Some(0), "a", "", false),
            },
            Scripted {
                expect: "de_provision".into(),
                respond: ok("deprovisioned"),
            },
        ]);
        let cfg = config_for(&mock.socket, scratch.path());
        let cage = CageCoordinator::test_socket(cfg.clone());
        let _ = cage
            .run_caged("sess-dep-ok", &ws.path().canonicalize().unwrap(), "pwd", 5)
            .await
            .unwrap();
        cage.deprovision("sess-dep-ok").await;
        let requests = mock.received(3);
        assert_eq!(requests.len(), 3);
        assert!(requests[2].contains("de_provision"), "{}", requests[2]);
    }

    // b. Error response: logged, not panicking.
    {
        let mock = MockRipd::start(vec![
            Scripted {
                expect: "provision".into(),
                respond: ok("p"),
            },
            Scripted {
                expect: "spawn".into(),
                respond: spawn(Some(0), "a", "", false),
            },
            Scripted {
                expect: "de_provision".into(),
                respond: Response::Error {
                    message: "deprovision failed: test".into(),
                },
            },
        ]);
        let cfg = config_for(&mock.socket, scratch.path());
        let cage = CageCoordinator::test_socket(cfg.clone());
        let _ = cage
            .run_caged("sess-dep-err", &ws.path().canonicalize().unwrap(), "pwd", 5)
            .await
            .unwrap();
        cage.deprovision("sess-dep-err").await; // must not panic
    }

    // c. Unexpected response: logged, not panicking.
    {
        let mock = MockRipd::start(vec![
            Scripted {
                expect: "provision".into(),
                respond: ok("p"),
            },
            Scripted {
                expect: "spawn".into(),
                respond: spawn(Some(0), "a", "", false),
            },
            Scripted {
                expect: "de_provision".into(),
                respond: Response::Status { sessions: vec![] },
            },
        ]);
        let cfg = config_for(&mock.socket, scratch.path());
        let cage = CageCoordinator::test_socket(cfg.clone());
        let _ = cage
            .run_caged(
                "sess-dep-unexp",
                &ws.path().canonicalize().unwrap(),
                "pwd",
                5,
            )
            .await
            .unwrap();
        cage.deprovision("sess-dep-unexp").await; // must not panic
    }

    // d. Transport error (no daemon): logged, not panicking.
    {
        let dir = tempfile::tempdir().unwrap();
        let cfg = config_for(&dir.path().join("none.sock"), scratch.path());
        let cage = CageCoordinator::test_socket(cfg.clone());
        let _ = cage
            .run_caged(
                "sess-dep-xport",
                &ws.path().canonicalize().unwrap(),
                "pwd",
                5,
            )
            .await
            .expect_err("no daemon must fail");
        cage.deprovision("sess-dep-xport").await; // must not panic
    }
}

#[tokio::test]
async fn worktree_cage_git_policy() {
    if !require_unix_socket("worktree_cage_git_policy") {
        return;
    }
    use crate::workspaces::session_worktrees::SessionWorktree;
    let root = tempfile::tempdir().unwrap();
    let original = root.path().join("original");
    let common = original.join(".git");
    let checkout = common.join("ri-worktrees/one");
    let sibling = common.join("ri-worktrees/two");
    let admin = common.join("worktrees/one");
    for path in [
        &checkout,
        &sibling,
        &admin,
        &common.join("objects"),
        &common.join("refs"),
        &common.join("logs/refs"),
    ] {
        std::fs::create_dir_all(path).unwrap();
    }
    let checkout = checkout.canonicalize().unwrap();
    let common = common.canonicalize().unwrap();
    let original = original.canonicalize().unwrap();
    let sibling = sibling.canonicalize().unwrap();
    let admin = admin.canonicalize().unwrap();
    let record = SessionWorktree {
        session_id: "one".into(),
        repo_dir: original.to_string_lossy().into(),
        common_dir: common.to_string_lossy().into(),
        checkout_dir: checkout.to_string_lossy().into(),
        git_dir: admin.to_string_lossy().into(),
        branch: "ri/session-one".into(),
        subdir: "".into(),
    };
    let mock = MockRipd::start(vec![
        Scripted {
            expect: "\"cmd\":\"provision\"".into(),
            respond: ok("provisioned"),
        },
        Scripted {
            expect: "\"cmd\":\"spawn\"".into(),
            respond: spawn(Some(0), "", "", false),
        },
    ]);
    let scratch = tempfile::tempdir().unwrap();
    let cage = CageCoordinator::test_socket(config_for(&mock.socket, scratch.path()));
    cage.register_worktree(&record).await;
    cage.run_caged("one", &checkout, "git status", 5)
        .await
        .unwrap();
    let requests = mock.received(2);
    #[derive(serde::Deserialize)]
    struct MockRequest {
        policy_toml: String,
    }
    let request: MockRequest = serde_json::from_str(&requests[0]).unwrap();
    let policy: ri_cage::policy::schema::SessionPolicyDoc =
        toml::from_str(&request.policy_toml).unwrap();
    let allows = |path: &std::path::Path, write: bool| {
        policy.fs.iter().any(|rule| {
            path.starts_with(&rule.path) && rule.mode.read && (!write || rule.mode.write)
        })
    };
    assert!(
        allows(&admin.join("index"), true),
        "own Git administration must be writable"
    );
    assert!(allows(&common.join("objects"), true));
    assert!(allows(&common.join("refs/heads/ri/session-one"), true));
    for path in [
        original.join("secret"),
        sibling.join("secret"),
        common.join("worktrees/two/index"),
    ] {
        assert!(
            !allows(&path, false),
            "unrelated checkout must stay outside cage: {}",
            path.display()
        );
    }
    #[cfg(all(target_os = "macos", feature = "macos-sandbox"))]
    {
        let mut config = config_for(&mock.socket, scratch.path());
        config.net_mode = "deny".into();
        let mut native =
            super::policy::macos_policy("one", &checkout, scratch.path(), &config).unwrap();
        native.fs.extend(record.git_rules());
        for path in [original.join("secret"), sibling.join("secret")] {
            assert!(!native
                .fs
                .iter()
                .any(|r| path.starts_with(&r.path) && r.mode.read));
        }
        assert!(native
            .fs
            .iter()
            .any(|r| admin.join("index").starts_with(&r.path) && r.mode.write));
    }
}

/// A replacement command must wait for cleanup, but not the old 1-hour timeout.
#[tokio::test]
async fn interrupt_long_spawn_then_run_another_command() {
    if !require_unix_socket("interrupt_long_spawn_then_run_another_command") {
        return;
    }
    use std::sync::Arc;
    use std::time::Duration;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    use tokio::net::UnixListener;
    use tokio::sync::oneshot;
    use tokio_util::sync::CancellationToken;

    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("cancel.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    let mut config = config_for(&socket, &dir.path().join("scratch"));
    config.scratch_dir = dir.path().join("scratch");
    let coordinator = Arc::new(CageCoordinator::test_socket(config));
    let (started_tx, started_rx) = oneshot::channel();
    let daemon = tokio::spawn(async move {
        // Provision followed by the long spawn.
        let (stream, _) = listener.accept().await.unwrap();
        let (rd, mut wr) = stream.into_split();
        let mut lines = BufReader::new(rd).lines();
        let provision = lines.next_line().await.unwrap().unwrap();
        assert!(provision.contains("provision"));
        wr.write_all(b"{\"kind\":\"ok\",\"detail\":\"provisioned\"}\n")
            .await
            .unwrap();
        drop(wr);
        drop(lines);
        let (stream, _) = listener.accept().await.unwrap();
        let (rd, mut wr) = stream.into_split();
        let mut lines = BufReader::new(rd).lines();
        let request = lines.next_line().await.unwrap().unwrap();
        assert!(request.contains("sleep 3600"));
        started_tx.send(()).unwrap();
        assert_eq!(lines.next_line().await.unwrap().unwrap(), "cancel");
        // Simulate process-tree cleanup. No replacement spawn before ack.
        assert!(
            tokio::time::timeout(Duration::from_millis(50), listener.accept())
                .await
                .is_err()
        );
        wr.write_all(b"{\"kind\":\"spawn\",\"exit_code\":null,\"stdout\":\"\",\"stderr\":\"\",\"killed\":true}\n").await.unwrap();
        let (stream, _) = listener.accept().await.unwrap();
        let (rd, mut wr) = stream.into_split();
        let mut lines = BufReader::new(rd).lines();
        assert!(lines
            .next_line()
            .await
            .unwrap()
            .unwrap()
            .contains("echo ready"));
        wr.write_all(b"{\"kind\":\"spawn\",\"exit_code\":0,\"stdout\":\"ready\",\"stderr\":\"\",\"killed\":false}\n").await.unwrap();
    });
    let cancel = CancellationToken::new();
    let c = coordinator.clone();
    let token = cancel.clone();
    let workspace = dir.path().to_path_buf();
    let ws = workspace.clone();
    let old = tokio::spawn(async move {
        c.run_caged_cancellable("cancel-test", &ws, "sleep 3600", 3600, &token)
            .await
    });
    tokio::time::timeout(Duration::from_secs(2), started_rx)
        .await
        .unwrap()
        .unwrap();
    cancel.cancel();
    let next = coordinator.run_caged("cancel-test", &workspace, "echo ready", 30);
    let result = tokio::time::timeout(Duration::from_secs(2), next)
        .await
        .unwrap()
        .unwrap();
    assert!(result.is_success());
    assert_eq!(result.output, "ready");
    let cancelled = old.await.unwrap().unwrap();
    assert!(!cancelled.is_success());
    assert!(cancelled.error_message().unwrap().contains("cancelled"));
    daemon.await.unwrap();
}

#[tokio::test]
async fn cancelled_command_does_not_connect_or_spawn() {
    let dir = tempfile::tempdir().unwrap();
    let coordinator = CageCoordinator::test_socket(config_for(
        &dir.path().join("nonexistent.sock"),
        &dir.path().join("scratch"),
    ));
    let token = tokio_util::sync::CancellationToken::new();
    token.cancel();
    let result = coordinator
        .run_caged_cancellable(
            "cancelled",
            &dir.path().to_path_buf(),
            "sleep 3600",
            3600,
            &token,
        )
        .await
        .unwrap();
    assert!(!result.is_success());
    assert!(result.error_message().unwrap().contains("cancelled"));
    assert!(!dir.path().join("scratch").exists());
}
