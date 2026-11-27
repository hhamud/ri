//! Fuzz-corpus regression replay (test-only).
//!
//! Replays the libFuzzer corpora from `./fuzz/corpus` through the same
//! harness bodies used by the cargo-fuzz targets, so
//! `cargo llvm-cov -p ri-sdk --lib fuzz_corpus_replay` reports fuzz-only
//! coverage. Lives inside the lib (rather than `tests/`) because macOS
//! llvm-cov does not attribute generic/derived code executed through a
//! separately-linked rlib — in-lib unit tests instrument fully.

pub mod protocol { use crate as ri_sdk; include!("../fuzz/targets/protocol.rs"); }
pub mod context { use crate as ri_sdk; include!("../fuzz/targets/context.rs"); }
pub mod summary { use crate as ri_sdk; include!("../fuzz/targets/summary.rs"); }
pub mod parsers { use crate as ri_sdk; include!("../fuzz/targets/parsers.rs"); }
pub mod models { use crate as ri_sdk; include!("../fuzz/targets/models.rs"); }

use std::path::PathBuf;

#[test]
fn fuzz_corpus_replay() {
    let corpus_root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("fuzz/corpus");
    let targets: &[(&str, fn(&[u8]))] = &[
        ("fuzz_protocol", protocol::protocol),
        ("fuzz_context", context::context),
        ("fuzz_summary", summary::summary),
        ("fuzz_parsers", parsers::parsers),
        ("fuzz_models", models::models),
    ];
    let mut total = 0usize;
    for (name, f) in targets {
        let dir = corpus_root.join(name);
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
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
        return;
    }
}
