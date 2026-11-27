//! Replays the libFuzzer corpora from ./fuzz/corpus through the same
//! harness bodies, so `cargo llvm-cov -p ri-cage --test fuzz_corpus_replay`
//! reports fuzz-only coverage.
pub mod grant {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/fuzz/targets/grant.rs"
    ));
}
pub mod paths {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/fuzz/targets/paths.rs"
    ));
}
pub mod policy_docs {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/fuzz/targets/policy_docs.rs"
    ));
}
pub mod protocol {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/fuzz/targets/protocol.rs"
    ));
}
pub mod registry {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/fuzz/targets/registry.rs"
    ));
}

use std::path::PathBuf;

type FuzzTarget = (&'static str, fn(&[u8]));

#[test]
fn replay_corpora() {
    let corpus_root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("fuzz/corpus");
    let targets: &[FuzzTarget] = &[
        ("fuzz_grant", grant::grant),
        ("fuzz_paths", paths::paths),
        ("fuzz_policy_docs", policy_docs::policy_docs),
        ("fuzz_protocol", protocol::protocol),
        ("fuzz_registry", registry::registry),
    ];
    let mut total = 0usize;
    for (name, f) in targets {
        let dir = corpus_root.join(name);
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in rd.flatten() {
            let p = entry.path();
            if p.is_file() {
                let data = std::fs::read(&p).expect("read corpus file");
                f(&data);
                total += 1;
            }
        }
    }
    println!("replayed {total} corpus files");
    if total == 0 {
        eprintln!("no corpus files found — run the fuzzers first (skipping)");
    }
}
