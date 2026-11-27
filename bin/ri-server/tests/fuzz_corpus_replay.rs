#![allow(unexpected_cfgs)]
#![cfg(any(fuzzing, coverage))]
//! Replays the libFuzzer corpus from ./fuzz/corpus through the same
//! harness body, so `cargo llvm-cov -p server --test fuzz_corpus_replay`
//! reports fuzz-only coverage.
pub mod workspace_parsers {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/fuzz/targets/workspace_parsers.rs"
    ));
}

use std::path::PathBuf;

#[test]
fn replay_corpora() {
    let corpus_root =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("fuzz/corpus/fuzz_workspace_parsers");
    let mut total = 0usize;
    let Ok(rd) = std::fs::read_dir(&corpus_root) else {
        return;
    };
    for entry in rd.flatten() {
        let p = entry.path();
        if p.is_file() {
            let data = std::fs::read(&p).expect("read corpus file");
            workspace_parsers::workspace_parsers(&data);
            total += 1;
        }
    }
    println!("replayed {total} corpus files");
    assert!(total > 0, "no corpus files found — run the fuzzer first");
}
