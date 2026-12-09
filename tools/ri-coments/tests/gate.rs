// coments:allow: the header says what these assertions are about — staged-index semantics.
//! End-to-end tests for `gate --staged`, the mode the pre-commit hook runs.
//!
//! Each test builds a throwaway git repository under `CARGO_TARGET_TMPDIR` and
//! runs the real binary in it, so the assertions are about staged-index
//! semantics rather than about our own parsing helpers.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// A scratch repository with one commit and a clean index.
struct Repo {
    dir: PathBuf,
}

impl Repo {
    fn new(name: &str) -> Repo {
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("gate-{name}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create scratch repo");

        let repo = Repo { dir };
        repo.git(&["-c", "init.defaultBranch=main", "init", "--quiet"]);
        repo.write("src/lib.rs", "pub fn base() {}\n");
        repo.git(&["add", "."]);
        repo.commit("base");
        repo
    }

    fn git(&self, args: &[&str]) -> Output {
        let output = Command::new("git")
            .args(args)
            .current_dir(&self.dir)
            .env("GIT_AUTHOR_NAME", "ri")
            .env("GIT_AUTHOR_EMAIL", "ri@localhost")
            .env("GIT_COMMITTER_NAME", "ri")
            .env("GIT_COMMITTER_EMAIL", "ri@localhost")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_SYSTEM", "/dev/null")
            .output()
            .expect("run git");
        assert!(
            output.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        output
    }

    fn commit(&self, message: &str) {
        self.git(&["-c", "commit.gpgsign=false", "commit", "-q", "-m", message]);
    }

    fn write(&self, path: &str, contents: &str) {
        let full = self.dir.join(path);
        if let Some(parent) = full.parent() {
            std::fs::create_dir_all(parent).expect("create parent");
        }
        std::fs::write(&full, contents).expect("write file");
    }

    fn stage(&self, path: &str) {
        self.git(&["add", "--", path]);
    }

    /// Run `ri-coments gate --staged` (plus `extra`) in the repo.
    fn gate(&self, extra: &[&str]) -> (i32, String) {
        let mut args = vec!["gate", "--staged"];
        args.extend_from_slice(extra);
        let output = Command::new(env!("CARGO_BIN_EXE_ri-coments"))
            .args(&args)
            .current_dir(&self.dir)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_SYSTEM", "/dev/null")
            .output()
            .expect("run ri-coments");
        let mut text = String::from_utf8_lossy(&output.stdout).to_string();
        text.push_str(&String::from_utf8_lossy(&output.stderr));
        (output.status.code().unwrap_or(-1), text)
    }
}

#[test]
fn staged_doc_comment_blocks_the_commit() {
    let repo = Repo::new("doc-comment");
    repo.write("src/notes.rs", "/// Why this exists.\npub fn notes() {}\n");
    repo.stage("src/notes.rs");

    let (code, out) = repo.gate(&["--verbose"]);
    assert_eq!(code, 1, "expected failure, got:\n{out}");
    assert!(out.contains("FAIL"), "missing FAIL line:\n{out}");
    assert!(out.contains("+1"), "missing delta:\n{out}");
    assert!(out.contains("src/notes.rs"), "missing path:\n{out}");
    assert!(
        out.contains("Why this exists."),
        "missing comment text:\n{out}"
    );
}

#[test]
fn staged_line_comment_on_existing_file_blocks_the_commit() {
    let repo = Repo::new("line-comment");
    repo.write("src/lib.rs", "// a note\npub fn base() {}\n");
    repo.stage("src/lib.rs");

    let (code, out) = repo.gate(&[]);
    assert_eq!(code, 1, "expected failure, got:\n{out}");
    assert!(out.contains("0 -> 1"), "expected both counts shown:\n{out}");
}

#[test]
fn allow_marker_lets_a_file_through() {
    let repo = Repo::new("allow");
    repo.write(
        "src/lib.rs",
        "// coments:allow\n// rationale: drops all capabilities\npub fn base() {}\n",
    );
    repo.stage("src/lib.rs");

    let (code, out) = repo.gate(&[]);
    assert_eq!(code, 0, "expected pass, got:\n{out}");
    assert!(
        out.contains("allow"),
        "expected the skip to be reported:\n{out}"
    );
}

#[test]
fn allow_marker_reason_is_reported() {
    let repo = Repo::new("allow-reason");
    repo.write(
        "src/lib.rs",
        "// coments:allow: drops every capability before exec\n// drops all capabilities\npub fn base() {}\n",
    );
    repo.stage("src/lib.rs");

    let (code, out) = repo.gate(&[]);
    assert_eq!(code, 0, "expected pass, got:\n{out}");
    assert!(
        out.contains("drops every capability before exec"),
        "expected the reason to be echoed back:\n{out}"
    );
}

#[test]
fn mentioning_the_marker_mid_comment_does_not_exempt() {
    let repo = Repo::new("allow-mention");
    // The marker has to start the comment; prose that merely names it is an
    // ordinary comment and must still be counted.
    repo.write(
        "src/lib.rs",
        "// this file would need a coments:allow marker to keep notes\n// a note\npub fn base() {}\n",
    );
    repo.stage("src/lib.rs");

    let (code, out) = repo.gate(&[]);
    assert_eq!(code, 1, "expected failure, got:\n{out}");
}

#[test]
fn removing_comments_passes() {
    let repo = Repo::new("removal");
    repo.write("src/lib.rs", "/// doc\npub fn base() {}\n");
    repo.stage("src/lib.rs");
    repo.commit("add doc comment");

    repo.write("src/lib.rs", "pub fn base() {}\n");
    repo.stage("src/lib.rs");

    let (code, out) = repo.gate(&[]);
    assert_eq!(code, 0, "expected pass, got:\n{out}");
}

#[test]
fn unstaged_comments_are_ignored_because_the_index_is_clean() {
    let repo = Repo::new("unstaged");
    // Written to the worktree but never staged: the next commit would not
    // contain it, so the hook must not block.
    repo.write("src/scratch.rs", "// not staged yet\npub fn scratch() {}\n");

    let (code, out) = repo.gate(&[]);
    assert_eq!(code, 0, "expected pass, got:\n{out}");
}

#[test]
fn quiet_silences_the_success_line() {
    let repo = Repo::new("quiet");
    repo.write("src/lib.rs", "pub fn changed() {}\n");
    repo.stage("src/lib.rs");

    let (code, out) = repo.gate(&["--quiet"]);
    assert_eq!(code, 0, "expected pass, got:\n{out}");
    assert!(out.trim().is_empty(), "expected no output, got:\n{out}");
}

#[test]
fn counted_comments_in_strings_do_not_trip_the_hook() {
    let repo = Repo::new("strings");
    repo.write(
        "src/lib.rs",
        "pub fn url() -> &'static str {\n    \"http://example.com//path\"\n}\n",
    );
    repo.stage("src/lib.rs");

    let (code, out) = repo.gate(&[]);
    assert_eq!(code, 0, "expected pass, got:\n{out}");
}
