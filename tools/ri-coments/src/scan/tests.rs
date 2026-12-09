// coments:allow: the fixtures are the input under test, so the header states what they prove.
//! Lexer fixtures: every case here is something a naive `//`-scanner gets wrong.
//!
//! The interesting failures are not "did it find the comment" but "did it eat
//! code": a regex stripper happily deletes `http://…` out of a string literal
//! and turns `'a` lifetimes into parse errors. Each fixture therefore checks
//! both the count and that the non-comment token stream survives stripping.

use super::*;

/// `(source, expected number of comments incl. doc attributes)`.
const FIXTURES: &[(&str, usize)] = &[
    // Comments hidden inside literals.
    ("let url = \"http://example.com//path\";", 0),
    ("let s = r#\"a // b */ c\"#;", 0),
    ("let s = r##\"// not a comment\"##;", 0),
    ("let s = \"a\\\"//\";", 0),
    ("let s = \"line\\\n  // not a comment\";", 0),
    ("let b = b\"// bytes\";", 0),
    // Char literals that look like comment delimiters.
    ("let c = '/';", 0),
    ("let c = '\"';", 0),
    ("let c = '\\'';", 0),
    ("let c = '\\n';", 0),
    ("let b = b'/';", 0),
    // Lifetimes are not char literals.
    ("fn f<'a>(x: &'a str) -> &'a str { x }", 0),
    ("fn f<'a, 'b>(x: &'a str, y: &'b str) {}", 0),
    // Comments that contain delimiters.
    ("/* a /* nested */ still */", 1),
    ("// /* not open", 1),
    ("/* // line marker inside block */", 1),
    // The doc-comment forms and their lookalikes.
    ("/// doc\nlet a = 1;", 1),
    ("//! inner doc\nlet a = 1;", 1),
    ("//// plain, not doc\nlet a = 1;", 1),
    ("/*** plain /**/", 1),
    ("/**/\nlet a = 1;", 1),
    ("/** doc */\nlet a = 1;", 1),
    ("/*! inner doc */\nlet a = 1;", 1),
    ("#[doc = \"x\"]\nlet a = 1;", 1),
    ("#![doc = \"x\"]\nlet a = 1;", 1),
    ("#[doc(hidden)]\nlet a = 1;", 0),
    // Shebang lines are not Rust, and must not shift report positions.
    ("#!/usr/bin/env run-cargo-script\nlet a = 1; // one", 1),
    // Multibyte text in a comment must not corrupt the output.
    ("/// héllo → wörld\nlet a = 1;", 1),
    // Truncated file: still a comment, still removable.
    ("let a = 1; /* unterminated", 1),
];

fn kinds(src: &str) -> Vec<Kind> {
    comments(src).into_iter().map(|c| c.kind).collect()
}

/// Strip, then prove nothing but comments changed.
fn assert_strip_preserves(src: &str) {
    let stripped = strip(src);
    assert_eq!(
        tally(&stripped).comments(),
        0,
        "comments survived stripping of {src:?}: {stripped:?}"
    );
    if let Err(err) = untouched_by_strip(src, &stripped) {
        panic!("{err}\nsource: {src:?}\nstripped: {stripped:?}");
    }
    assert_eq!(
        stripped.matches('\n').count(),
        src.matches('\n').count(),
        "line structure changed for {src:?}: {stripped:?}"
    );
}

#[test]
fn fixtures_count_comments() {
    for (src, expected) in FIXTURES {
        assert_eq!(comments(src).len(), *expected, "fixture {src:?}");
    }
}

#[test]
fn fixtures_strip_without_damage() {
    for (src, _) in FIXTURES {
        assert_strip_preserves(src);
    }
}

#[test]
fn classifies_every_doc_form() {
    assert_eq!(kinds("/// x"), [Kind::DocOuter]);
    assert_eq!(kinds("//! x"), [Kind::DocInner]);
    assert_eq!(kinds("//// x"), [Kind::Line]);
    assert_eq!(kinds("///// x"), [Kind::Line]);
    assert_eq!(kinds("/** x */"), [Kind::DocOuter]);
    assert_eq!(kinds("/*! x */"), [Kind::DocInner]);
    assert_eq!(kinds("/*** x */"), [Kind::Block]);
    assert_eq!(kinds("/**/"), [Kind::Block]);
    assert_eq!(kinds("// x"), [Kind::Line]);
    assert_eq!(kinds("/* x */"), [Kind::Block]);
    assert_eq!(kinds("#[doc = \"x\"]\nfn f() {}"), [Kind::DocAttr]);
    assert_eq!(kinds("# [ doc = \"x\" ]\nfn f() {}"), [Kind::DocAttr]);
}

#[test]
fn reports_line_and_column() {
    let src = "let a = 1;\n// two\n    /* three */\n";
    let found = comments(src);
    assert_eq!(found.len(), 2);
    assert_eq!((found[0].line, found[0].col), (2, 1));
    assert_eq!((found[1].line, found[1].col), (3, 5));
}

#[test]
fn ranges_cover_the_comment_text() {
    let src = "let a = 1; // tail\n";
    let comment = &comments(src)[0];
    assert_eq!(&src[comment.range.clone()], "// tail");
    assert_eq!(comment.text, "// tail");
}

#[test]
fn shebang_does_not_shift_positions() {
    let src = "#!/usr/bin/env run-cargo-script\nlet a = 1; // one\n";
    let found = comments(src);
    assert_eq!(found.len(), 1);
    assert_eq!((found[0].line, found[0].col), (2, 12));
}

#[test]
fn strip_removes_doc_comments_but_keeps_doc_attributes() {
    let src = "//! Module docs.\n//! More.\n\n/// Item docs.\n#[doc = \"kept\"]\npub fn f() {}\n";
    assert_eq!(strip(src), "\n\n\n\n#[doc = \"kept\"]\npub fn f() {}\n");
}

#[test]
fn strip_blanks_block_comments_in_place() {
    let src = "let a = /* one */ 1;\n";
    let expected = format!("let a = {} 1;\n", " ".repeat("/* one */".len()));
    assert_eq!(strip(src), expected);
    assert_strip_preserves(src);
}

#[test]
fn strip_keeps_interior_of_multiline_strings() {
    // A whitespace-only line inside a literal is data, not a blank line.
    let src = "let s = \"a\n   \nb\"; // tail\n";
    let stripped = strip(src);
    assert!(
        stripped.starts_with("let s = \"a\n   \nb\";"),
        "{stripped:?}"
    );
    assert_strip_preserves(src);
}

#[test]
fn strip_leaves_no_trailing_whitespace_on_comment_lines() {
    let src = "fn f() {\n    // note\n    let a = 1;\n}\n";
    assert_eq!(strip(src), "fn f() {\n\n    let a = 1;\n}\n");
}

#[test]
fn verification_catches_a_botched_strip() {
    let src = "let a = 1; // one\n";
    let damaged = src.replace('1', "2");
    assert!(untouched_by_strip(src, &damaged).is_err());

    let truncated = "let a = ";
    assert!(untouched_by_strip(src, truncated).is_err());
}

#[test]
fn verification_accepts_a_clean_strip() {
    let src = "/// doc\nfn f() {\n    let a = 1; // one\n}\n";
    untouched_by_strip(src, &strip(src)).expect("clean strip");
}

#[test]
fn tally_breaks_down_by_kind() {
    let src = "//! m\n// plain\n/// d\n/* b */\n#[doc = \"x\"]\n";
    let t = tally(src);
    assert_eq!(t.get(Kind::DocInner), 1);
    assert_eq!(t.get(Kind::Line), 1);
    assert_eq!(t.get(Kind::DocOuter), 1);
    assert_eq!(t.get(Kind::Block), 1);
    assert_eq!(t.get(Kind::DocAttr), 1);
    assert_eq!(t.total(), 5);
    assert_eq!(t.comments(), 4);
    assert_eq!(t.plain(), 2);
    assert_eq!(t.documented(), 3);

    let mut merged = Tally::default();
    merged.merge(t);
    merged.merge(t);
    assert_eq!(merged.total(), 10);
}

#[test]
fn doc_attr_state_machine_recovers_from_dead_ends() {
    // `#[doc]` has no `=`; the following `#[doc = …]` must still be found,
    // which is what the "stray # restarts" arm of the machine is for.
    assert_eq!(comments("#[doc] #[doc = \"x\"]").len(), 1);
    assert_eq!(comments("#[doc = \"a\"] #[doc = \"b\"]").len(), 2);
    assert_eq!(comments("#![doc = \"crate docs\"]").len(), 1);
    assert_eq!(comments("# [ doc = \"spaced\" ]").len(), 1);
    // Not doc attributes: `doc` nested inside another attribute, or called.
    assert_eq!(comments("#[allow(doc = \"x\")]").len(), 0);
    assert_eq!(comments("#[doc(alias = \"x\")]").len(), 0);
    assert_eq!(comments("#[doc(hidden)]").len(), 0);
}

#[test]
fn doc_attr_reports_the_hash_position() {
    let src = "fn f() {}\n#[doc = \"x\"]\nstruct S;\n";
    let found = comments(src);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].kind, Kind::DocAttr);
    assert_eq!((found[0].line, found[0].col), (2, 1));
    assert_eq!(found[0].text, DOC_ATTR_LABEL);
}

#[test]
fn line_classification_separates_code_comments_and_blanks() {
    let src = "fn f() {\n    // note\n\n    let a = 1; /* tail */\n}\n";
    let starts = line_starts(src);
    let kinds = classify_lines(src, &starts);
    assert_eq!(
        kinds,
        [
            LineKind::Code,        // fn f() {
            LineKind::CommentOnly, //     // note
            LineKind::Blank,       // (empty)
            LineKind::Code,        //     let a = 1; /* tail */
            LineKind::Code,        // }
        ]
    );
}

#[test]
fn empty_and_comment_free_sources_are_clean() {
    assert!(comments("").is_empty());
    assert_eq!(strip(""), "");
    assert_eq!(strip("fn f() {}\n"), "fn f() {}\n");
    assert_strip_preserves("");
}
