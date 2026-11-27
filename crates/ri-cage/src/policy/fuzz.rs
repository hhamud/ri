//! Seeded pseudo-fuzzers for the policy pipeline (CI-friendly, no
//! libFuzzer dependency). Iteration count via RI_FUZZ_ITERS (default
//! 10_000; `RI_FUZZ_ITERS=500000 cargo test -p ri-cage-policy -- --nocapture`
//! for a deep run).

#![cfg(test)]

use super::{
    canonical_path,
    compile::compile_session,
    grant::validate_manifest,
    is_within,
    merge::merge_policies,
    schema::{
        Caps, ExecPolicy, FsMode, FsRule, NetEntry, NetMode, NetPolicy, SessionPolicyDoc,
        ToolManifest,
    },
};

fn iters() -> u64 {
    std::env::var("RI_FUZZ_ITERS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(10_000)
}

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

fn random_path(rng: &mut Rng) -> String {
    let comps = [
        "a", "b", "c", "..", ".", "x y", "//", "~", "work", "etc", "usr",
    ];
    let mut p = String::new();
    let n = rng.below(8);
    for _ in 0..n {
        p.push('/');
        p.push_str(comps[rng.below(comps.len() as u64) as usize]);
        if rng.below(3) == 0 {
            p.push_str("//");
        }
    }
    if p.is_empty() {
        p.push('/');
    }
    p
}

#[test]
fn fuzz_canonical_path() {
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    for _ in 0..iters() {
        let p = random_path(&mut rng);
        let c1 = canonical_path(&p);
        // Idempotent.
        assert_eq!(c1, canonical_path(&c1), "not idempotent: {p:?}");
        // Normalized: no trailing slash (except root), no dot components.
        assert!(
            !(c1.len() > 1 && c1.ends_with('/')),
            "trailing slash: {p:?} -> {c1:?}"
        );
        for comp in c1.split('/') {
            assert_ne!(comp, ".", "{p:?} -> {c1:?}");
            assert_ne!(comp, "..", "{p:?} -> {c1:?}");
        }
        // Must start with '/'.
        assert!(c1.starts_with('/'), "{p:?} -> {c1:?}");
        // The root rule is within everything canonical.
        assert!(is_within(&c1, "/"));
    }
}

#[test]
fn fuzz_within_consistency() {
    let mut rng = Rng(0xABCD_DCBA_1234_5678);
    for _ in 0..iters() {
        let a = canonical_path(&random_path(&mut rng));
        let b = canonical_path(&random_path(&mut rng));
        let expect = b == "/" || a == b || a.starts_with(&format!("{b}/"));
        assert_eq!(is_within(&a, &b), expect, "a={a:?} b={b:?}");
        // Reflexive.
        assert!(is_within(&a, &a));
    }
}

fn random_fs_rule(rng: &mut Rng) -> FsRule {
    FsRule {
        path: canonical_path(&random_path(rng)),
        mode: FsMode {
            read: rng.below(2) == 0,
            write: rng.below(2) == 0,
            exec: rng.below(2) == 0,
        },
    }
}

fn random_policy(rng: &mut Rng) -> SessionPolicyDoc {
    let n = rng.below(20) as usize;
    SessionPolicyDoc {
        version: 1,
        session: None,
        default_deny: rng.below(2) == 0,
        fs: crate::policy::merge::canonicalize_fs(
            &(0..n).map(|_| random_fs_rule(rng)).collect::<Vec<_>>(),
        ),
        net: NetPolicy {
            mode: [
                NetMode::DenyAll,
                NetMode::AllowPublic,
                NetMode::Allowlist,
                NetMode::AllowAll,
            ][rng.below(4) as usize],
            allowlist: (0..(rng.below(6) as usize))
                .map(|_| NetEntry {
                    addr: if rng.below(2) == 0 {
                        format!(
                            "{}.{}.{}.{}",
                            rng.below(256),
                            rng.below(256),
                            rng.below(256),
                            rng.below(256)
                        )
                        .parse()
                        .unwrap()
                    } else {
                        format!("2001:db8::{:x}", rng.below(0xFFFF))
                            .parse()
                            .unwrap()
                    },
                    prefix_len: Some((rng.below(129)) as u8),
                    proto: [
                        crate::policy::schema::TransportProtocol::Tcp,
                        crate::policy::schema::TransportProtocol::Udp,
                        crate::policy::schema::TransportProtocol::Any,
                    ][rng.below(3) as usize],
                    port: rng.below(65536) as u16,
                })
                .collect(),
            dns: vec![],
        },
        exec: ExecPolicy {
            mode: [
                crate::policy::schema::ExecMode::DenyAll,
                crate::policy::schema::ExecMode::AllowDirs,
                crate::policy::schema::ExecMode::AllowAll,
            ][rng.below(3) as usize],
            dirs: (0..rng.below(4) as usize)
                .map(|_| canonical_path(&random_path(rng)))
                .collect(),
        },
        ..Default::default()
    }
}

#[test]
fn fuzz_compile_never_panics_and_respects_bounds() {
    let mut rng = Rng(0xF00D_CAFE_BEEF_0001);
    for _ in 0..iters() {
        let doc = random_policy(&mut rng);
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            compile_session(&doc, rng.next())
        }));
        let updates = match result {
            Ok(Ok(u)) => u,
            Ok(Err(_)) => continue, // over-limit paths/rules are fine — must error, not panic
            Err(_) => panic!("compile_session panicked on {doc:?}"),
        };
        let mut n_paths = 0u32;
        let mut net_rules = 0u32;
        for u in &updates {
            match u {
                crate::policy::compile::MapUpdate::SessionUpsert { policy, .. } => {
                    n_paths = policy.n_paths;
                    assert!(policy.net_mode <= 3 && policy.exec_mode <= 2);
                }
                crate::policy::compile::MapUpdate::PathRule(r) => {
                    assert_eq!(r.prefix, canonical_path(&r.prefix));
                    assert!(r.prefix.len() <= crate::policy::compile::MAX_PATH_LEN);
                    assert_eq!(r.mode & !7, 0);
                }
                crate::policy::compile::MapUpdate::NetRule(r) => {
                    assert!(r.prefix_len <= 128);
                    assert!(r.proto <= 2);
                    net_rules += 1;
                }
                crate::policy::compile::MapUpdate::SessionRemove { .. } => {}
            }
        }
        assert_eq!(
            n_paths as usize,
            crate::policy::merge::canonicalize_fs(&doc.fs).len(),
            "n_paths mismatch for {doc:?}"
        );
        // allowlist + default DNS rule
        let expect_net = doc.net.allowlist.len() as u32 + 1;
        assert_eq!(net_rules, expect_net);
    }
}

#[test]
fn fuzz_merge_deny_wins() {
    let mut rng = Rng(0x5EED_5EED_5EED_5EED);
    for _ in 0..iters() {
        let lower = random_policy(&mut rng);
        let higher = random_policy(&mut rng);
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            merge_policies(&[lower.clone(), higher.clone()])
        }));
        let merged = match result {
            Ok(m) => m,
            Err(_) => panic!("merge panicked on {lower:?} {higher:?}"),
        };
        // Higher layer wins on scalars.
        assert_eq!(merged.default_deny, higher.default_deny);
        assert_eq!(merged.net.mode, higher.net.mode);
        // Explicit denies from EITHER layer survive (deny always wins).
        for rule in lower.fs.iter().chain(higher.fs.iter()) {
            if rule.mode.is_none() {
                let c = canonical_path(&rule.path);
                assert!(
                    merged.fs.iter().any(|r| r.path == c && r.mode.is_none()),
                    "deny lost: {c:?}"
                );
            }
        }
    }
}

#[test]
fn fuzz_grant_validation() {
    let mut rng = Rng(0xD0E5_0D0E_5D0E_50DE);
    for _ in 0..iters() {
        let session = random_policy(&mut rng);
        let manifest = ToolManifest {
            tool: "t".into(),
            caps: Caps {
                fs: crate::policy::merge::canonicalize_fs(
                    &(0..rng.below(4) as usize)
                        .map(|_| random_fs_rule(&mut rng))
                        .collect::<Vec<_>>(),
                ),
                net: session
                    .net
                    .allowlist
                    .iter()
                    .take(rng.below(4) as usize)
                    .chain(std::iter::once(&NetEntry {
                        addr: "8.8.8.8".parse().unwrap(),
                        prefix_len: Some(32),
                        proto: crate::policy::schema::TransportProtocol::Tcp,
                        port: 443,
                    }))
                    .cloned()
                    .collect(),
                exec_dirs: vec![],
                rate: vec![],
            },
            ttl: ["once", "session", "reuse"][rng.below(3) as usize].into(),
        };
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            validate_manifest(&session, &manifest)
        }));
        let outcome = match result {
            Ok(o) => o,
            Err(_) => panic!("validate_manifest panicked on {session:?} {manifest:?}"),
        };
        if let Err(crate::policy::grant::GrantRejection::FsOutsideCeiling { path, .. }) = &outcome {
            // The rejected path really is outside every non-deny ceiling
            // rule (with the requested mode bits covered).
            let c = canonical_path(path);
            let manifest_rule = manifest
                .caps
                .fs
                .iter()
                .find(|r| canonical_path(&r.path) == c);
            let want = manifest_rule.map(|r| r.mode).unwrap_or_default();
            let covered = session.fs.iter().filter(|r| !r.mode.is_none()).any(|r| {
                is_within(&c, &canonical_path(&r.path))
                    && (!want.read || r.mode.read)
                    && (!want.write || r.mode.write)
                    && (!want.exec || r.mode.exec)
            });
            assert!(!covered, "false rejection of {c:?} in {session:?}");
        }
    }
}

#[test]
fn fuzz_encode_addr_roundtrip() {
    let mut rng = Rng(0xA11CE_A11CE_A11CE);
    for _ in 0..iters() {
        let addr: std::net::IpAddr = if rng.below(2) == 0 {
            std::net::IpAddr::V4(
                format!(
                    "{}.{}.{}.{}",
                    rng.below(256),
                    rng.below(256),
                    rng.below(256),
                    rng.below(256)
                )
                .parse()
                .unwrap(),
            )
        } else {
            std::net::IpAddr::V6(
                format!(
                    "{:x}:{:x}:{:x}:{:x}:{:x}:{:x}:{:x}:{:x}",
                    rng.below(0xFFFF),
                    rng.below(0xFFFF),
                    rng.below(0xFFFF),
                    rng.below(0xFFFF),
                    rng.below(0xFFFF),
                    rng.below(0xFFFF),
                    rng.below(0xFFFF),
                    rng.below(0xFFFF)
                )
                .parse()
                .unwrap(),
            )
        };
        let bytes = crate::policy::compile::encode_addr(addr);
        match addr {
            std::net::IpAddr::V4(a) => {
                assert_eq!(&bytes[..10], &[0u8; 10]);
                assert_eq!(bytes[10], 0xFF);
                assert_eq!(bytes[11], 0xFF);
                assert_eq!(&bytes[12..16], &a.octets());
            }
            std::net::IpAddr::V6(a) => assert_eq!(bytes, a.octets()),
        }
    }
}
