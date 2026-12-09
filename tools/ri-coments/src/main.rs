//! `ri-coments` — report, gate and strip comments and doc comments.
//!
//! Comments are not part of the AST: `rustc` drops them while lexing, so no
//! rustc or clippy lint can even see one, let alone delete one. Anything that
//! rewrites source has to work on tokens instead, which is what this tool does
//! through `rustc_lexer` (the lexer rust-analyzer is built on). That matters
//! for correctness: `//` inside a URL literal, `*/` inside a raw string, `'a`
//! lifetimes and nested block comments are all handled the way the compiler
//! handles them, and never mistaken for comments to remove.

mod scan;
mod walk;

use std::collections::HashMap;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{bail, Context, Result};

use scan::{Kind, Tally};

const HELP: &str = "\
ri-coments — report, gate and strip comments in Rust sources

USAGE
  ri-coments report [--fail] [--all] [PATH...]
      Count comments and doc comments by kind. With --fail, exit 1 if any
      exist; with --all, list every file rather than the worst offenders.

  ri-coments gate --base <REV> [--verbose] [PATH...]
      Fail if any Rust file that changed against <REV> gains comments or doc
      comments. Files containing a `// coments:allow` line are skipped and
      reported. This is the CI rule: it stops new comments without demanding
      that the existing ones be rewritten.

  ri-coments strip --out <DIR> [--in-place] [PATH...]
      Write comment-free copies (doc comments included, `#[doc]` attributes
      kept) under <DIR>, mirroring the source tree; --in-place rewrites the
      tree instead and is destructive. Every file's non-comment token stream is
      verified unchanged before its stripped form is written.

PATH... defaults to the whole workspace. Exit codes: 0 clean, 1 rule violated,
2 usage or I/O error.
";

fn main() {
    match run() {
        Ok(code) => std::process::exit(code),
        Err(err) => {
            eprintln!("error: {err:#}");
            std::process::exit(2);
        }
    }
}

fn run() -> Result<i32> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(command) = args.first().map(String::as_str) else {
        print!("{HELP}");
        return Ok(0);
    };
    let rest = &args[1..];

    match command {
        "report" => {
            let mut fail = false;
            let mut all = false;
            let mut paths = Vec::new();
            for arg in rest {
                match arg.as_str() {
                    "--fail" => fail = true,
                    "--all" => all = true,
                    "-h" | "--help" => {
                        print!("{HELP}");
                        return Ok(0);
                    }
                    other if other.starts_with('-') => bail!("unknown flag {other:?}; try --help"),
                    other => paths.push(PathBuf::from(other)),
                }
            }
            report(fail, all, &paths)
        }
        "gate" => {
            let mut base = None;
            let mut verbose = false;
            let mut paths = Vec::new();
            let mut rest = rest.iter();
            while let Some(arg) = rest.next() {
                match arg.as_str() {
                    "--base" => {
                        base = Some(
                            rest.next()
                                .context("--base needs a git revision")?
                                .to_string(),
                        );
                    }
                    "--verbose" => verbose = true,
                    "-h" | "--help" => {
                        print!("{HELP}");
                        return Ok(0);
                    }
                    other if other.starts_with("--base=") => {
                        base = Some(other.trim_start_matches("--base=").to_string());
                    }
                    other if other.starts_with('-') => bail!("unknown flag {other:?}; try --help"),
                    other => paths.push(PathBuf::from(other)),
                }
            }
            let base = base.context("gate needs --base <REV> (for example --base origin/main)")?;
            gate(&base, verbose, &paths)
        }
        "strip" => {
            let mut out = None;
            let mut in_place = false;
            let mut paths = Vec::new();
            let mut rest = rest.iter();
            while let Some(arg) = rest.next() {
                match arg.as_str() {
                    "--out" => {
                        out = Some(PathBuf::from(
                            rest.next().context("--out needs a directory")?,
                        ));
                    }
                    "--in-place" => in_place = true,
                    "-h" | "--help" => {
                        print!("{HELP}");
                        return Ok(0);
                    }
                    other if other.starts_with("--out=") => {
                        out = Some(PathBuf::from(other.trim_start_matches("--out=")));
                    }
                    other if other.starts_with('-') => bail!("unknown flag {other:?}; try --help"),
                    other => paths.push(PathBuf::from(other)),
                }
            }
            strip(out, in_place, &paths)
        }
        "-h" | "--help" | "help" => {
            print!("{HELP}");
            Ok(0)
        }
        other => bail!("unknown command {other:?}; try --help"),
    }
}

/// Count comments across the tree.
fn report(fail: bool, all: bool, paths: &[PathBuf]) -> Result<i32> {
    let files = walk::rust_files(paths);
    if files.is_empty() {
        bail!("no Rust sources found under {}", join_paths(paths));
    }

    let mut totals = Tally::default();
    let mut per_file = Vec::with_capacity(files.len());
    let mut unreadable = 0usize;
    for file in &files {
        match fs::read_to_string(file) {
            Ok(src) => {
                let tally = scan::tally(&src);
                totals.merge(tally);
                per_file.push((file.clone(), tally));
            }
            Err(_) => unreadable += 1,
        }
    }

    let touched = per_file.iter().filter(|(_, t)| t.total() > 0).count();
    let mut out = String::new();
    let _ = writeln!(
        out,
        "scanned {} Rust file(s){}",
        num(files.len()),
        if unreadable > 0 {
            format!(" ({unreadable} unreadable, not UTF-8)")
        } else {
            String::new()
        }
    );
    let _ = writeln!(out);
    for kind in Kind::ALL {
        let _ = writeln!(out, "  {:<10} {:>7}", kind.label(), num(totals.get(kind)));
    }
    let _ = writeln!(out, "  {:<10} {:>7}", "—", "—");
    let _ = writeln!(
        out,
        "  {:<10} {:>7}   in {} of {} file(s)",
        "total",
        num(totals.total()),
        num(touched),
        num(files.len())
    );
    let _ = writeln!(
        out,
        "  {:<10} {:>7}   doc {} · plain {}",
        "breakdown",
        num(totals.total()),
        num(totals.documented()),
        num(totals.plain())
    );

    let mut ranked: Vec<&(PathBuf, Tally)> =
        per_file.iter().filter(|(_, t)| t.total() > 0).collect();
    ranked.sort_by(|a, b| b.1.total().cmp(&a.1.total()).then_with(|| a.0.cmp(&b.0)));

    let shown = if all {
        ranked.len()
    } else {
        ranked.len().min(15)
    };
    if shown > 0 {
        let _ = writeln!(out);
        for (path, tally) in ranked.iter().take(shown) {
            let _ = writeln!(
                out,
                "  {:>6}  {}  (doc {}, comment {})",
                num(tally.total()),
                show(path),
                num(tally.documented()),
                num(tally.plain())
            );
        }
        if shown < ranked.len() {
            let _ = writeln!(
                out,
                "  … {} more file(s); rerun with --all",
                num(ranked.len() - shown)
            );
        }
    }
    print!("{out}");

    Ok(if fail && totals.total() > 0 { 1 } else { 0 })
}

/// Fail when a change adds comments.
fn gate(base: &str, verbose: bool, paths: &[PathBuf]) -> Result<i32> {
    let merge_base = git(&["merge-base", base, "HEAD"])
        .with_context(|| format!("resolving merge base of {base} and HEAD"))?;
    let listing = git(&[
        "diff",
        "--name-only",
        "--no-renames",
        &format!("{merge_base}...HEAD"),
        "--",
        "*.rs",
    ])?;

    let wanted: Vec<PathBuf> = listing
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(PathBuf::from)
        .filter(|path| path.exists())
        .filter(|path| paths.is_empty() || paths.iter().any(|root| path.starts_with(root)))
        .collect();

    if wanted.is_empty() {
        println!("no changed Rust files against {base} ({merge_base}); nothing to gate");
        return Ok(0);
    }

    let mut offenders = Vec::new();
    let mut allowed = Vec::new();
    for path in &wanted {
        let Ok(head) = fs::read_to_string(path) else {
            continue;
        };
        if head.lines().any(|line| line.trim() == "// coments:allow") {
            allowed.push(path.clone());
            continue;
        }
        let base_src = git_show(&merge_base, path)?;
        let base_tally = base_src.as_deref().map(scan::tally).unwrap_or_default();
        let head_tally = scan::tally(&head);
        if head_tally.total() > base_tally.total() {
            offenders.push((path.clone(), base_tally, head_tally, base_src, head));
        }
    }

    if !allowed.is_empty() {
        for path in &allowed {
            println!("allow  {}  (`// coments:allow`)", path.display());
        }
    }

    if offenders.is_empty() {
        println!(
            "ok     {} changed Rust file(s) against {base} ({merge_base}); no new comments",
            wanted.len()
        );
        return Ok(0);
    }

    for (path, before, after, base_src, head) in &offenders {
        let added = after.total() - before.total();
        println!(
            "FAIL   {}  {} -> {} (+{}, doc {:+}, comment {:+})",
            path.display(),
            before.total(),
            after.total(),
            added,
            delta(after.documented(), before.documented()),
            delta(after.plain(), before.plain()),
        );
        if verbose {
            for line in new_comments(base_src.as_deref(), head) {
                println!("         {line}");
            }
        }
    }
    println!();
    println!(
        "{} file(s) added comments or doc comments. Remove them, or add a \
         `// coments:allow` line to the file if it needs prose comments \
         (sandbox/security rationale, for example).",
        offenders.len()
    );
    Ok(1)
}

/// Write comment-free copies.
fn strip(out: Option<PathBuf>, in_place: bool, paths: &[PathBuf]) -> Result<i32> {
    match (&out, in_place) {
        (Some(_), true) => bail!("--out and --in-place are mutually exclusive"),
        (None, false) => bail!("strip needs --out <DIR> (or --in-place to rewrite the tree)"),
        _ => {}
    }

    let files = walk::rust_files(paths);
    if files.is_empty() {
        bail!("no Rust sources found under {}", join_paths(paths));
    }
    let cwd = std::env::current_dir().context("reading current directory")?;

    let mut written = 0usize;
    let mut unchanged = 0usize;
    let mut unreadable = 0usize;
    for file in &files {
        let Ok(src) = fs::read_to_string(file) else {
            unreadable += 1;
            continue;
        };
        let stripped = scan::strip(&src);
        scan::untouched_by_strip(&src, &stripped).map_err(|err| {
            anyhow::anyhow!(
                "refusing to write {}: stripping changed non-comment tokens ({err})",
                file.display()
            )
        })?;
        let leftover = scan::tally(&stripped);
        if leftover.comments() != 0 {
            bail!(
                "refusing to write {}: {} comment(s) survived stripping",
                file.display(),
                leftover.comments()
            );
        }
        if stripped == src {
            unchanged += 1;
            if in_place {
                // Nothing to rewrite, and rewriting would only churn mtimes.
                continue;
            }
        }

        let dest = if in_place {
            file.clone()
        } else {
            let relative = file.strip_prefix(&cwd).unwrap_or(file);
            out.as_ref().expect("checked above").join(relative)
        };
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
        }
        fs::write(&dest, &stripped).with_context(|| format!("writing {}", dest.display()))?;
        written += 1;
    }

    println!(
        "{} file(s) written, {} already comment-free, {} unreadable{}",
        num(written),
        num(unchanged),
        num(unreadable),
        match (&out, in_place) {
            (Some(dir), _) => format!(" → {}", dir.display()),
            _ => " (in place)".to_string(),
        }
    );
    if written > 0 && !in_place {
        println!("source tree untouched; the stripped copy is an artifact, not a commit");
    }
    Ok(0)
}

/// Comment lines in `head` that have no counterpart in `base`.
///
/// Matches on kind plus trimmed text, so a moved comment is not reported as new
/// while a reworded one is.
fn new_comments(base: Option<&str>, head: &str) -> Vec<String> {
    let mut baseline: HashMap<(Kind, String), usize> = HashMap::new();
    for comment in base.map(scan::comments).unwrap_or_default() {
        *baseline.entry((comment.kind, comment.text)).or_default() += 1;
    }

    let mut found = Vec::new();
    for comment in scan::comments(head) {
        let key = (comment.kind, comment.text.clone());
        match baseline.get_mut(&key) {
            Some(count) if *count > 0 => *count -= 1,
            _ => {
                if found.len() == 5 {
                    found.push("  …".to_string());
                    break;
                }
                found.push(format!(
                    "{}:{}  {}  {}",
                    comment.line,
                    comment.col,
                    comment.kind.label(),
                    comment.text
                ));
            }
        }
    }
    found
}

fn delta(after: usize, before: usize) -> i64 {
    after as i64 - before as i64
}

fn git(args: &[&str]) -> Result<String> {
    let output = Command::new("git")
        .args(args)
        .output()
        .with_context(|| format!("running `git {}`", args.join(" ")))?;
    if !output.status.success() {
        bail!(
            "`git {}` failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&output.stdout)
        .trim_end()
        .to_string())
}

/// Contents of `path` at `rev`, or `None` when the file did not exist yet.
fn git_show(rev: &str, path: &Path) -> Result<Option<String>> {
    let spec = format!("{rev}:{}", path.display());
    let output = Command::new("git")
        .args(["show", &spec])
        .output()
        .with_context(|| format!("running `git show {spec}`"))?;
    if !output.status.success() {
        return Ok(None);
    }
    Ok(String::from_utf8(output.stdout).ok())
}

/// Path as typed by the user: no `./` noise in reports.
fn show(path: &Path) -> String {
    let text = path.display().to_string();
    text.strip_prefix("./").unwrap_or(&text).to_string()
}

fn join_paths(paths: &[PathBuf]) -> String {
    if paths.is_empty() {
        ".".to_string()
    } else {
        paths
            .iter()
            .map(|path| path.display().to_string())
            .collect::<Vec<_>>()
            .join(", ")
    }
}

/// `1234` -> `1_234`, so big counts stay readable.
fn num(value: usize) -> String {
    let digits = value.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push('_');
        }
        out.push(ch);
    }
    out
}
