use std::path::PathBuf;

#[test]
fn replay_corpora() {
    let corpus_root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("corpus");
    let targets: &[(&str, fn(&[u8]))] = &[(
        "fuzz_workspace_parsers",
        ri_server_fuzz::workspace_parsers::workspace_parsers,
    )];
    let f = targets[0].1;
    let mut total = 0usize;
    for (name, _) in targets {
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
        // Exercise built-in seeds on a clean checkout too, without writing
        // generated corpus files into the source tree.
        let seed: [(&str, &[u8]); 3] = [
            (
                "docx.xml",
                br#"<w:document><w:p><w:r><w:t>Hello world</w:t></w:r></w:p></w:document>"#,
            ),
            (
                "digest.md",
                br#"# Weekly digest

- Fix the widget
* Ship v2
"#,
            ),
            ("txt.txt", br#"plain text document for indexing"#),
        ];
        for (_, bytes) in seed {
            f(bytes);
            total += 1;
        }
    }
    assert!(total > 0, "no corpus files found — run the fuzzers first");
}
