//! ri-cage: eBPF session cage.
//!
//! The daemon (ripd) and SDK live here. Linux eBPF enforcement is feature-gated. An opt-in macOS sandbox runner
//! is available separately; disabled backends never execute uncontained commands.

pub mod client;
/// Policy schema, merging, compilation, and capability grants.
pub mod policy;
/// Control-plane protocol between `ri-server` / `ripd` CLI and `ripd`.
pub mod protocol;
/// Persisted session registry (pure file logic, cross-platform).
pub mod registry;
#[cfg(unix)]
pub mod takeover;
/// Shared `moka`-backed persistent `ri-cage-worker` client and pool.
pub mod worker_client;

pub use protocol::{Request, Response, SessionStatus, CONTROL_SOCKET_ENV};

#[cfg(all(target_os = "linux", feature = "linux-ebpf"))]
pub mod daemon;

#[cfg(feature = "macos-sandbox")]
pub mod macos;

#[cfg(not(all(target_os = "linux", feature = "linux-ebpf")))]
pub mod daemon {
    //! No-op daemon on non-Linux hosts; ri-cage enforcement is gateway-only.
    use std::path::PathBuf;

    pub fn unavailable() -> &'static str {
        "the ripd daemon requires Linux and the linux-ebpf Cargo feature; macOS uses the macos-sandbox runner"
    }

    pub fn default_socket_path() -> PathBuf {
        PathBuf::from("/run/ri-cage/ripd.sock")
    }

    pub fn default_audit_dir() -> PathBuf {
        dirs_next::home_dir()
            .unwrap_or_else(|| PathBuf::from("/tmp"))
            .join(".ri/cage/audit")
    }

    pub fn ensure_root() -> anyhow::Result<()> {
        anyhow::bail!("the linux-ebpf daemon is not enabled for this target")
    }
}

#[cfg(test)]
mod tests {
    use crate::protocol::*;

    /// Seeded fuzz: hostile bytes fed to the protocol types must never
    /// panic; junk must be rejected; anything accepted must re-serialize
    /// losslessly (RI_FUZZ_ITERS, default 2_000).
    #[test]
    fn fuzz_protocol_hostile_input() {
        struct Rng(u64);
        impl Rng {
            fn next(&mut self) -> u64 {
                let mut x = self.0;
                x ^= x >> 12;
                x ^= x << 25;
                x ^= x >> 27;
                self.0 = x;
                x.wrapping_mul(0x2545F4914F6CDD1D)
            }
        }
        let iters: u64 = std::env::var("RI_FUZZ_ITERS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(2_000);
        let mut rng = Rng(0x9E3779B97F4A7C15);
        for _ in 0..iters {
            let mut bytes: Vec<u8> = Vec::new();
            for _ in 0..rng.next() % 128 {
                bytes.push((rng.next() % 256) as u8);
            }
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                if let Ok(req) = serde_json::from_slice::<Request>(&bytes) {
                    let rt = serde_json::to_vec(&req).unwrap();
                    let back: Request = serde_json::from_slice(&rt).unwrap();
                    let _ = back;
                }
                if let Ok(resp) = serde_json::from_slice::<Response>(&bytes) {
                    let rt = serde_json::to_vec(&resp).unwrap();
                    let back: Response = serde_json::from_slice(&rt).unwrap();
                    let _ = back;
                }
            }))
            .expect("protocol types must never panic on hostile input");
        }
    }

    #[test]
    fn request_response_json_roundtrip() {
        let req = Request::Provision {
            session_id: "s1".into(),
            uid: 1000,
            gid: 1000,
            policy_toml: "version = 1\n".into(),
            timeout_secs: 42,
        };
        let json = serde_json::to_string(&req).unwrap();
        let back: Request = serde_json::from_str(&json).unwrap();
        match back {
            Request::Provision {
                session_id,
                timeout_secs,
                ..
            } => {
                assert_eq!(session_id, "s1");
                assert_eq!(timeout_secs, 42);
            }
            _ => panic!("wrong variant"),
        }
        // Tagged enum must survive: {"cmd":"provision",...}
        assert!(json.contains("\"cmd\":\"provision\""), "{json}");

        let resp = Response::Spawn {
            exit_code: Some(0),
            stdout: "out".into(),
            stderr: "err".into(),
            killed: false,
        };
        let spawn = Request::Spawn {
            session_id: "s1".into(),
            command: "pwd".into(),
            timeout_secs: 5,
            cwd: Some("/tmp".into()),
            tool: Some("bash".into()),
        };
        let json = serde_json::to_string(&spawn).unwrap();
        assert!(json.contains(r#""cwd":"/tmp""#), "{json}");
        let back: Request = serde_json::from_str(&json).unwrap();
        assert!(matches!(back, Request::Spawn { cwd: Some(c), .. } if c == "/tmp"));
        // Older clients (no cwd) must still deserialize.
        let legacy = serde_json::from_str::<Request>(
            r#"{"cmd":"spawn","session_id":"s","command":"pwd","timeout_secs":1}"#,
        )
        .unwrap();
        assert!(matches!(legacy, Request::Spawn { cwd: None, .. }));
        let json = serde_json::to_string(&resp).unwrap();
        let back: Response = serde_json::from_str(&json).unwrap();
        match back {
            Response::Spawn {
                exit_code, stdout, ..
            } => {
                assert_eq!(exit_code, Some(0));
                assert_eq!(stdout, "out");
            }
            _ => panic!("wrong variant"),
        }
        assert!(json.contains("\"kind\":\"spawn\""), "{json}");
    }

    #[test]
    fn error_and_status_responses_roundtrip() {
        let err = Response::Error {
            message: "no".into(),
        };
        let json = serde_json::to_string(&err).unwrap();
        assert!(json.contains("\"kind\":\"error\""), "{json}");
        let back: Response = serde_json::from_str(&json).unwrap();
        assert!(matches!(back, Response::Error { message } if message == "no"));

        let st = Response::Status { sessions: vec![] };
        let json = serde_json::to_string(&st).unwrap();
        assert!(json.contains("\"kind\":\"status\""), "{json}");
        let back: Response = serde_json::from_str(&json).unwrap();
        assert!(matches!(back, Response::Status { sessions } if sessions.is_empty()));
    }

    #[test]
    fn spawn_without_cwd_omits_the_field() {
        let req = Request::Spawn {
            session_id: "s".into(),
            command: "pwd".into(),
            timeout_secs: 5,
            cwd: None,
            tool: None,
        };
        let json = serde_json::to_string(&req).unwrap();
        assert!(!json.contains("cwd"), "cwd None must be omitted: {json}");
        assert!(!json.contains("tool"), "tool None must be omitted: {json}");
        let back: Request = serde_json::from_str(&json).unwrap();
        assert!(matches!(back, Request::Spawn { cwd: None, .. }));
    }

    #[test]
    fn status_with_policy_none_roundtrips() {
        let st = SessionStatus {
            session_id: "s".into(),
            cgroup: "/c".into(),
            cgroup_id: 1,
            pids: vec![],
            policy: None,
        };
        let json = serde_json::to_string(&st).unwrap();
        let back: SessionStatus = serde_json::from_str(&json).unwrap();
        assert_eq!(back.policy, None);
    }

    #[cfg(not(all(target_os = "linux", feature = "linux-ebpf")))]
    #[test]
    fn non_linux_daemon_stub_reports_unavailable() {
        assert!(super::daemon::unavailable().contains("linux-ebpf"));
        assert!(super::daemon::default_socket_path().starts_with("/run/ri-cage"));
        assert!(super::daemon::default_audit_dir().ends_with(".ri/cage/audit"));
        assert!(super::daemon::ensure_root().is_err());
    }

    #[test]
    fn session_status_roundtrip() {
        let st = SessionStatus {
            session_id: "s".into(),
            cgroup: "/sys/fs/cgroup/ri.slice/ri.session.s".into(),
            cgroup_id: 7,
            pids: vec![1, 2],
            policy: Some(crate::policy::compile::CompiledPolicy {
                flags: 3,
                n_paths: 2,
                exec_mode: 1,
                net_mode: 1,
                wx: 0,
                raw_sock: 0,
                bind_loopback: 1,
                fd_registry: 0,
            }),
        };
        let json = serde_json::to_string(&st).unwrap();
        let back: SessionStatus = serde_json::from_str(&json).unwrap();
        assert_eq!(back.cgroup_id, 7);
        assert_eq!(back.pids, vec![1, 2]);
        assert_eq!(back.policy.unwrap().n_paths, 2);
    }

    /// Seeded fuzz: hostile policy TOML fed to the daemon's parser must
    /// never panic; anything accepted must round-trip through the
    /// compiler (or fail with a clean error, never a panic).
    #[test]
    fn fuzz_policy_toml_hostile_inputs() {
        struct Rng(u64);
        impl Rng {
            fn next(&mut self) -> u64 {
                let mut x = self.0;
                x ^= x >> 12;
                x ^= x << 25;
                x ^= x >> 27;
                self.0 = x;
                x.wrapping_mul(0x2545F4914F6CDD1D)
            }
        }
        let iters: u64 = std::env::var("RI_FUZZ_ITERS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(5_000);
        let mut rng = Rng(0x0704_C1C7);
        // A valid prefix makes interesting cases reach the parser instead
        // of failing on version checks every time.
        let prefix = "version = 1\ndefault_deny = true\n";
        for _ in 0..iters {
            let mut bytes: Vec<u8> = Vec::new();
            for _ in 0..rng.next() % 256 {
                bytes.push((rng.next() % 256) as u8);
            }
            let body = String::from_utf8_lossy(&bytes).to_string();
            let doc = format!("{prefix}{body}");
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                if let Ok(parsed) = toml::from_str::<crate::policy::schema::SessionPolicyDoc>(&doc)
                {
                    let _ = crate::policy::compile::compile_session(&parsed, 0);
                }
            }))
            .expect("policy parse/compile must never panic on hostile TOML");
        }
    }
}
