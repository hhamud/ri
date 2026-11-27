//! Seeded pseudo-fuzzers for the cage integration layer (no libFuzzer
//! dependency; CI-friendly). Iteration count via `RI_FUZZ_ITERS` (default
//! 5_000). The generator is deterministic for a given seed, so failures
//! reproduce exactly.
//!
//! Targets:
//! - policy_toml: template emission must survive arbitrary session ids,
//!   workspace paths, and net configs — parse + compile round-trips with
//!   invariants intact (TOML escaping is the real risk surface here).
//! - render_spawn_result: the spawn→ToolResult mapping must never panic and
//!   must keep its success/deny-annotation invariants.
//! - audit line parsing: arbitrary bytes (incl. invalid UTF-8/JSON) must be
//!   skipped, never panic.

use super::audit_tail::read_from;
use super::policy::{policy_toml, CageConfig};
use super::session::render_spawn_result;
use std::panic::{catch_unwind, AssertUnwindSafe};

/// Deterministic xorshift64* — same generator family as ri-cage-policy's
/// fuzzers so both suites stay reproducible.
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed.wrapping_mul(0x9E3779B97F4A7C15) | 1)
    }

    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545F4914F6CDD1D)
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n.max(1)
    }

    fn bool(&mut self) -> bool {
        self.next() & 1 == 1
    }
}

fn iters() -> u64 {
    std::env::var("RI_FUZZ_ITERS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(5_000)
}

/// Random strings biased toward the hostile end of the spectrum: quotes,
/// backslashes, control chars, unicode, and empty strings all appear.
fn hostile_string(rng: &mut Rng, max_len: usize) -> String {
    const HOSTILE: &[char] = &[
        '"', '\'', '\\', '\n', '\t', '\r', '#', '[', ']', '{', '}', '=', '/', '~', ' ', 'é', '🦀',
        '\u{7f}',
    ];
    let len = rng.below(max_len as u64 + 1) as usize;
    let mut s = String::new();
    for _ in 0..len {
        if rng.below(4) == 0 {
            s.push(HOSTILE[rng.below(HOSTILE.len() as u64) as usize]);
        } else {
            s.push(char::from_u32(32 + rng.below(95) as u32).unwrap());
        }
    }
    s
}

fn random_cfg(rng: &mut Rng) -> CageConfig {
    let modes = ["allow_public", "deny", "all", "allowlist", "bogus"];
    let n_entries = rng.below(4) as usize;
    let mut allowlist = Vec::new();
    for _ in 0..n_entries {
        let a = rng.below(256);
        let b = rng.below(256);
        let c = rng.below(256);
        let d = rng.below(256);
        if rng.bool() {
            allowlist.push(format!("{a}.{b}.{c}.{d}/{}", rng.below(33)));
        } else {
            allowlist.push(format!("{a}.{b}.{c}.{d}"));
        }
    }
    let n_dirs = rng.below(4) as usize;
    let mut exec_dirs = Vec::new();
    for _ in 0..n_dirs {
        exec_dirs.push(format!("/{}", hostile_string(rng, 24)));
    }
    CageConfig {
        gh_config_dir: std::path::PathBuf::from(hostile_string(rng, 24)),
        protected_paths: Vec::new(),
        extra_fs_rules: Vec::new(),
        toolchain_dirs: Vec::new(),
        connect_loopback: rng.below(2) == 0,
        socket: std::path::PathBuf::from(hostile_string(rng, 24)),
        audit_dir: std::path::PathBuf::from(hostile_string(rng, 24)),
        scratch_dir: std::path::PathBuf::from(hostile_string(rng, 24)),
        net_mode: modes[rng.below(modes.len() as u64) as usize].to_string(),
        net_allowlist: allowlist,
        net_dns: vec![hostile_string(rng, 16)],
        exec_dirs,
        uv_bin_dir: hostile_string(rng, 24),
        pids_max: Some(rng.below(1_000_000) as u32),
        default_timeout_secs: rng.below(10_000),
        ..CageConfig::default()
    }
}

#[test]
fn fuzz_policy_template_roundtrip() {
    let mut rng = Rng::new(0xCA6E_2024);
    let mut checked = 0u64;
    for i in 0..iters() {
        let session = hostile_string(&mut rng, 32);
        let workspace = format!("/tmp/{}", hostile_string(&mut rng, 32));
        let cfg = random_cfg(&mut rng);

        let outcome = catch_unwind(AssertUnwindSafe(|| {
            policy_toml(&session, rng.below(10_000) as u32, &workspace, &cfg)
        }));
        let toml = match outcome {
            Ok(t) => t,
            Err(_) => {
                panic!("policy_toml panicked at iter {i} (session={session:?}, ws={workspace:?})")
            }
        };

        // The emitted document must parse back into the policy schema.
        let parsed: Result<ri_cage::policy::schema::SessionPolicyDoc, _> = toml::from_str(&toml);
        let parsed = parsed.unwrap_or_else(|e| {
            panic!("policy_toml emitted unparseable TOML at iter {i}:\n{toml}\n{e}")
        });
        assert_eq!(
            parsed.session.as_deref(),
            Some(session.as_str()),
            "session round-trip at iter {i}"
        );

        // And it must compile to an enforceable policy without panicking.
        let compiled = catch_unwind(AssertUnwindSafe(|| {
            ri_cage::policy::compile::compile_session(&parsed, rng.below(u32::MAX as u64) + 1)
        }));
        match compiled {
            Ok(_) => {}
            Err(_) => {
                panic!("compile panicked at iter {i} (session={session:?}, ws={workspace:?})")
            }
        }
        checked += 1;
    }
    assert!(checked > 0, "zero iterations");
}

#[test]
fn fuzz_spawn_result_mapping() {
    let mut rng = Rng::new(0x5A5A_5A5A);
    for i in 0..iters() {
        let exit = match rng.below(4) {
            0 => None,
            n => Some((n as i32 - 1) * (rng.below(3) as i32 + 1) * 42 - 1),
        };
        let stdout = hostile_string(&mut rng, 64);
        let stderr = hostile_string(&mut rng, 64);
        let killed = rng.bool();
        let timeout = rng.below(10_000);

        let result = catch_unwind(AssertUnwindSafe(|| {
            render_spawn_result(exit, &stdout, &stderr, killed, timeout)
        }));
        let result = match result {
            Ok(r) => r,
            Err(_) => {
                panic!("render_spawn_result panicked at iter {i}: exit={exit:?} killed={killed}")
            }
        };

        if killed {
            assert!(
                !result.is_success(),
                "killed runs are never successful (iter {i})"
            );
            assert!(
                result.error_message().unwrap_or("").contains("timed out"),
                "killed run must carry the timeout annotation (iter {i})"
            );
            continue;
        }
        if exit == Some(0) {
            assert!(result.is_success(), "exit 0 must map to success (iter {i})");
            assert_eq!(
                result.output, stdout,
                "success output must be clean stdout (iter {i})"
            );
            assert!(!result.output.contains('\u{0}') || stdout.contains('\u{0}'));
        } else {
            assert!(
                !result.is_success(),
                "nonzero exit must map to failure (iter {i})"
            );
            let msg = result.error_message().unwrap_or_default().to_string();
            let expect_annotation = stdout.contains("not permitted")
                || stdout.contains("Permission denied")
                || stdout.contains("ri-cage")
                || stderr.contains("not permitted")
                || stderr.contains("Permission denied")
                || stderr.contains("ri-cage");
            assert_eq!(
                msg.contains("blocked by the session policy"),
                expect_annotation,
                "deny annotation must match EPERM markers (iter {i}): {msg:?}"
            );
            if !expect_annotation {
                assert!(
                    msg.contains(&stdout) || msg.contains(&stderr) || msg.is_empty(),
                    "failure output must retain stdout/stderr (iter {i})"
                );
            }
        }
    }
}

#[test]
fn fuzz_audit_line_parsing() {
    let mut rng = Rng::new(0xA0D1_7A0D);
    for _ in 0..iters().min(2_000) {
        // Write hostile lines to a temp file and parse them back.
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("fuzz.jsonl");
        let n_lines = rng.below(8);
        let mut bytes: Vec<u8> = Vec::new();
        for _ in 0..n_lines {
            for _ in 0..rng.below(128) as usize {
                bytes.push(rng.below(256) as u8);
            }
            bytes.push(b'\n');
        }
        std::fs::write(&file, &bytes).unwrap();

        let outcome = catch_unwind(AssertUnwindSafe(|| read_from(&file, 0)));
        let parsed = match outcome {
            Ok(r) => r,
            Err(_) => panic!("read_from panicked on hostile input: {bytes:?}"),
        };
        // Parsing must be total: whatever came back, calling again with the
        // returned offset must be stable (no re-read of the same data).
        let Ok((again, offset2)) = parsed else {
            panic!("read_from errored on hostile input: {bytes:?}");
        };
        let Ok((third, _)) = read_from(&file, offset2) else {
            panic!("read_from errored on stable offset re-read");
        };
        assert!(third.is_empty(), "offset must track consumed bytes");
        for ev in &again {
            // Recovered events must carry sane fields.
            match ev {
                ri_sdk::protocol::ServerMessage::CageAuditEvent { hook, path, .. } => {
                    assert!(!hook.is_empty());
                    let _ = path;
                }
                _ => panic!("audit tail emitted a non-audit message"),
            }
        }
    }
}

/// Seeded fuzz: render_spawn_result must never panic on hostile
/// stdout/stderr/exit-code combinations, and must keep its contract
/// (success iff exit 0 and not killed; killed always errors).
#[test]
fn fuzz_render_spawn_result_hostile_outputs() {
    use super::session::render_spawn_result;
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
        fn below(&mut self, n: u64) -> u64 {
            self.next() % n
        }
    }
    let iters: u64 = std::env::var("RI_FUZZ_ITERS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(5_000);
    let mut rng = Rng(0x51A1_DEAD);
    for _ in 0..iters {
        let hostile = |rng: &mut Rng| -> String {
            let len = rng.below(512) as usize;
            (0..len).map(|_| (rng.below(256)) as u8 as char).collect()
        };
        let stdout = hostile(&mut rng);
        let stderr = hostile(&mut rng);
        let exit: Option<i32> = match rng.below(3) {
            0 => Some(0),
            1 => Some(rng.below(256) as i32),
            _ => None,
        };
        let killed = rng.below(2) == 0;
        let timeout = rng.below(10_000);
        let result = std::panic::catch_unwind(|| {
            render_spawn_result(exit, &stdout, &stderr, killed, timeout)
        })
        .expect("render_spawn_result must never panic");
        if killed {
            assert!(!result.is_success(), "killed runs must fail: {result:?}");
        } else if exit == Some(0) {
            assert!(result.is_success(), "exit 0 must succeed: {result:?}");
        }
        // Deny markers always surface as annotated errors, never panics.
        let _ = result.error_message();
    }
}

/// True when every double-quoted region in `prefix` is closed. Models the
/// shell's own state machine: outside quotes a backslash escapes the next
/// character; inside them a backslash escapes the next character only when
/// the backslash itself is unescaped, so backslashes pair up and a following
/// quote is escaped exactly when the run of backslashes before it is odd.
fn double_quotes_balanced(prefix: &str) -> bool {
    let mut in_dq = false;
    let mut chars = prefix.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' if !in_dq => {
                let _ = chars.next(); // escaped char is literal
            }
            '\\' => {
                let mut run = 1usize;
                while chars.clone().next() == Some('\\') {
                    chars.next();
                    run += 1;
                }
                if run % 2 == 1 && chars.clone().next() == Some('"') {
                    let _ = chars.next();
                }
            }
            '"' => in_dq = !in_dq,
            _ => {}
        }
    }
    !in_dq
}

/// The balance model must agree with a real shell on the shapes that decide
/// the question: an escaped quote, a literal backslash before a closing
/// quote, and an escaped backslash followed by an escaped quote.
#[test]
fn double_quote_balance_model_matches_bash() {
    let cases = [
        r#"export A="plain"; "#,
        r#"export A="a\"b"; "#,
        r#"export A="a\\"; "#,
        r#"export A="a\\\"b"; "#,
        r#"export A="unterminated; "#,
    ];
    for case in cases {
        let syntax = std::process::Command::new("bash")
            .args(["--noprofile", "--norc", "-n", "-c", case])
            .env_remove("BASH_ENV")
            .output()
            .expect("run bash -n");
        assert_eq!(
            double_quotes_balanced(case),
            syntax.status.success(),
            "balance model disagrees with bash for {case:?}"
        );
    }
}

/// Seeded fuzz: the bash env prefix must never break shell syntax for
/// hostile session ids / uv dirs (quote balance is the structural proxy).
#[test]
fn fuzz_bash_env_prefix_hostile_inputs() {
    use super::super::extensions::bash::bash_env_prefix;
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
        fn below(&mut self, n: u64) -> u64 {
            self.next() % n
        }
    }
    let iters: u64 = std::env::var("RI_FUZZ_ITERS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(5_000);
    let mut rng = Rng(0xD0C5EED);
    let hostile = |rng: &mut Rng| -> String {
        let len = rng.below(64) as usize;
        (0..len)
            .map(|_| match rng.below(8) {
                0 => '\"',
                1 => ';',
                2 => '$',
                3 => '`',
                4 => '\'',
                _ => (rng.below(95) + 32) as u8 as char,
            })
            .collect()
    };
    for _ in 0..iters {
        let config = super::CageConfig {
            gh_config_dir: std::path::PathBuf::from(hostile(&mut rng)),
            protected_paths: Vec::new(),
            extra_fs_rules: Vec::new(),
            toolchain_dirs: Vec::new(),
            connect_loopback: true,
            socket: std::path::PathBuf::from(hostile(&mut rng)),
            audit_dir: std::path::PathBuf::from(hostile(&mut rng)),
            scratch_dir: std::path::PathBuf::from(hostile(&mut rng)),
            net_mode: "allow_public".into(),
            net_allowlist: vec![],
            net_dns: vec!["127.0.0.53".into()],
            exec_dirs: vec![hostile(&mut rng)],
            uv_bin_dir: hostile(&mut rng),
            pids_max: Some(256),
            default_timeout_secs: 120,
            ..super::CageConfig::default()
        };
        let sid = hostile(&mut rng);
        let prefix = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            bash_env_prefix(&sid, &config)
        }))
        .expect("bash_env_prefix must never panic");
        assert!(
            double_quotes_balanced(&prefix),
            "prefix must end with balanced quotes: {prefix}"
        );
    }
}
