use std::path::PathBuf;

#[test]
fn replay_corpora() {
    let corpus_root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("corpus");
    let targets: &[(&str, fn(&[u8]))] = &[
        ("fuzz_protocol", ri_sdk_fuzz::harnesses::protocol),
        ("fuzz_context", ri_sdk_fuzz::harnesses::context),
        ("fuzz_summary", ri_sdk_fuzz::harnesses::summary),
        ("fuzz_parsers", ri_sdk_fuzz::harnesses::parsers),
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
    assert!(total > 0, "no corpus files found — run the fuzzers first");
}
