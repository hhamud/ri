//! Replays the libFuzzer corpora from ./fuzz/corpus through the same
//! harness bodies, so `cargo llvm-cov -p ri-sdk --test fuzz_corpus_replay`
//! reports fuzz-only coverage.
pub mod protocol {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/fuzz/targets/protocol.rs"
    ));
}
pub mod context {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/fuzz/targets/context.rs"
    ));
}
pub mod parsers {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/fuzz/targets/parsers.rs"
    ));
}
pub mod models {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/fuzz/targets/models.rs"
    ));
}

use std::path::PathBuf;

#[test]
fn replay_corpora() {
    let corpus_root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("fuzz/corpus");
    type Target = (&'static str, fn(&[u8]));
    let targets: &[Target] = &[
        ("fuzz_protocol", protocol::protocol),
        ("fuzz_context", context::context),
        ("fuzz_parsers", parsers::parsers),
        ("fuzz_models", models::models),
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
