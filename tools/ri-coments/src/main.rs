// coments:allow: this tool documents itself, and this header is the argument for its existence.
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
use clap::Parser as _;

use scan::{Kind, Tally};

/// Command line surface. Parsing, `--help` and usage errors are clap's job;
/// this type exists so each mode's flags are declared once, next to each other.
#[derive(Debug, clap::Parser)]
#[command(
    name = "ri-coments",
    version,
    about = "Report, gate and strip comments and doc comments in Rust sources",
    long_about = "\
Report, gate and strip comments and doc comments in Rust sources.

Comments never reach the AST — rustc drops them while lexing — so no rustc or \
clippy lint can see one, let alone delete one. This tool works on the token \
stream through rustc_lexer, the lexer rust-analyzer is built on, so `//` inside \
a string literal, `*/` inside a raw string and `'a` lifetimes are never mistaken \
for comments.

Exit codes: 0 clean, 1 rule violated, 2 usage or I/O error."
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Sub>,
}

#[derive(Debug, clap::Subcommand)]
enum Sub {
    /// Count comments and doc comments by kind
    Report(ReportArgs),
    /// Fail when a change adds comments or doc comments
    Gate(GateArgs),
    /// Write comment-free copies (destructive with --in-place)
    Strip(StripArgs),
}

#[derive(Debug, clap::Args)]
struct ReportArgs {
    /// Exit 1 if any comment or doc comment exists
    #[arg(long)]
    fail: bool,
    /// List every file instead of the worst offenders
    #[arg(long)]
    all: bool,
    /// Roots to scan (default: the whole workspace)
    #[arg(value_name = "PATH")]
    paths: Vec<PathBuf>,
}

#[derive(Debug, clap::Args)]
struct GateArgs {
    /// Git revision to diff against, e.g. origin/main (its merge base is used)
    #[arg(long, value_name = "REV", required_unless_present = "staged")]
    base: Option<String>,
    /// Check the git index — what the next commit would contain — not commits
    #[arg(long)]
    staged: bool,
    /// Print the offending comments themselves
    #[arg(long)]
    verbose: bool,
    /// Silence the success line; failures still print
    #[arg(long)]
    quiet: bool,
    /// Only consider these roots
    #[arg(value_name = "PATH")]
    paths: Vec<PathBuf>,
}

#[derive(Debug, clap::Args)]
struct StripArgs {
    /// Directory for the comment-free copies; the tree is left alone
    #[arg(long, value_name = "DIR", required_unless_present = "in_place")]
    out: Option<PathBuf>,
    /// Rewrite the working tree instead (destructive)
    #[arg(long, conflicts_with = "out")]
    in_place: bool,
    /// Roots to scan (default: the whole workspace)
    #[arg(value_name = "PATH")]
    paths: Vec<PathBuf>,
}

/// Where a stripped file goes.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Dest {
    /// A mirror of the tree under this directory.
    Out(PathBuf),
    /// Back over the original file.
    InPlace,
}

fn main() {
    match dispatch(Cli::parse()) {
        Ok(code) => std::process::exit(code),
        Err(err) => {
            eprintln!("error: {err:#}");
            std::process::exit(2);
        }
    }
}

fn dispatch(cli: Cli) -> Result<i32> {
    match cli.command {
        Some(Sub::Report(args)) => report(args.fail, args.all, &args.paths),
        Some(Sub::Gate(args)) => {
            let scope = if args.staged {
                Scope::Staged
            } else {
                Scope::Committed
            };
            gate(
                args.base.as_deref(),
                scope,
                args.verbose,
                args.quiet,
                &args.paths,
            )
        }
        Some(Sub::Strip(args)) => {
            // clap guarantees one of these two is set; state the invariant once.
            let dest = match (args.out, args.in_place) {
                (Some(dir), false) => Dest::Out(dir),
                (None, true) => Dest::InPlace,
                _ => bail!("strip needs --out <DIR> or --in-place"),
            };
            strip(&dest, &args.paths)
        }
        // Bare `ri-coments`: show usage instead of guessing at a default.
        None => {
            use clap::CommandFactory as _;
            Cli::command().print_help()?;
            println!();
            Ok(0)
        }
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

/// What the gate looks at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Scope {
    /// Commits on this branch, diffed against the merge base of `base` and HEAD.
    Committed,
    /// The index — what the next commit would contain. Used by the hook.
    Staged,
}

/// Fail when a change adds comments.
fn gate(
    base: Option<&str>,
    scope: Scope,
    verbose: bool,
    quiet: bool,
    paths: &[PathBuf],
) -> Result<i32> {
    let before_rev = match (scope, base) {
        (_, Some(base)) => git(&["merge-base", base, "HEAD"])
            .with_context(|| format!("resolving merge base of {base} and HEAD"))?,
        // Nothing has been committed on top of HEAD, so HEAD is the bar.
        (Scope::Staged, None) => "HEAD".to_string(),
        (Scope::Committed, None) => bail!("gate needs --base <REV> or --staged"),
    };

    let listing = match scope {
        Scope::Committed => git(&[
            "diff",
            "--name-only",
            "--no-renames",
            &format!("{before_rev}...HEAD"),
            "--",
            "*.rs",
        ])?,
        // ACMR: added, copied, modified, renamed — deleted files have no content.
        Scope::Staged => git(&[
            "diff",
            "--cached",
            "--name-only",
            "--no-renames",
            "--diff-filter=ACMR",
            &before_rev,
            "--",
            "*.rs",
        ])?,
    };

    let wanted: Vec<PathBuf> = listing
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(PathBuf::from)
        .filter(|path| paths.is_empty() || paths.iter().any(|root| path.starts_with(root)))
        .collect();

    if wanted.is_empty() {
        if !quiet {
            println!("no changed Rust files against {before_rev}; nothing to gate");
        }
        return Ok(0);
    }

    let mut offenders = Vec::new();
    let mut allowed = Vec::new();
    for path in &wanted {
        let head = match scope {
            Scope::Committed => match fs::read_to_string(path) {
                Ok(src) => src,
                Err(_) => continue,
            },
            Scope::Staged => match git_show_index(path)? {
                Some(src) => src,
                None => continue,
            },
        };
        if let Some(reason) = allow_reason(&head) {
            allowed.push((path.clone(), reason.to_string()));
            continue;
        }
        let base_src = git_show(&before_rev, path)?;
        let base_tally = base_src.as_deref().map(scan::tally).unwrap_or_default();
        let head_tally = scan::tally(&head);
        if head_tally.total() > base_tally.total() {
            offenders.push((path.clone(), base_tally, head_tally, base_src, head));
        }
    }

    if !allowed.is_empty() && !quiet {
        for (path, reason) in &allowed {
            if reason.is_empty() {
                println!("allow  {}  (`// coments:allow`)", show(path));
            } else {
                println!("allow  {}  (`// coments:allow`: {reason})", show(path));
            }
        }
    }

    if offenders.is_empty() {
        if !quiet {
            println!(
                "ok     {} changed Rust file(s) against {before_rev}; no new comments",
                wanted.len()
            );
        }
        return Ok(0);
    }

    for (path, before, after, base_src, head) in &offenders {
        let added = after.total() - before.total();
        println!(
            "FAIL   {}  {} -> {} (+{}, doc {:+}, comment {:+})",
            show(path),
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
         (sandbox/security rationale, for example), with the reason after the \
         marker so the exemption explains itself. `git commit --no-verify` \
         bypasses this check.",
        offenders.len()
    );
    Ok(1)
}

/// Write comment-free copies.
fn strip(dest: &Dest, paths: &[PathBuf]) -> Result<i32> {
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

        let target = match dest {
            // Mirror the tree, including files that had nothing to strip, so the
            // output is complete enough to compile.
            Dest::Out(dir) => {
                if stripped == src {
                    unchanged += 1;
                }
                dir.join(file.strip_prefix(&cwd).unwrap_or(file))
            }
            // Rewriting in place: a file with nothing to strip is left alone
            // rather than rewritten with identical bytes.
            Dest::InPlace => {
                if stripped == src {
                    unchanged += 1;
                    continue;
                }
                file.clone()
            }
        };

        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
        }
        fs::write(&target, &stripped).with_context(|| format!("writing {}", target.display()))?;
        written += 1;
    }

    println!(
        "{} file(s) written, {} already comment-free, {} unreadable{}",
        num(written),
        num(unchanged),
        num(unreadable),
        match dest {
            Dest::Out(dir) => format!(" → {}", dir.display()),
            Dest::InPlace => " (in place)".to_string(),
        }
    );
    if written > 0 && matches!(dest, Dest::Out(_)) {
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
    git_show_spec(&format!("{rev}:{}", path.display()))
}

/// Contents of `path` as staged in the index, or `None` when the index has no
/// such file (deleted, or never added).
fn git_show_index(path: &Path) -> Result<Option<String>> {
    git_show_spec(&format!(":{}", path.display()))
}

/// `git show <spec>` for a blob spec such as `HEAD:src/lib.rs` or `:src/lib.rs`.
fn git_show_spec(spec: &str) -> Result<Option<String>> {
    let output = Command::new("git")
        .args(["show", spec])
        .output()
        .with_context(|| format!("running `git show {spec}`"))?;
    if !output.status.success() {
        return Ok(None);
    }
    Ok(String::from_utf8(output.stdout).ok())
}

/// The reason recorded by a `// coments:allow` line, if the source carries one.
///
/// The marker may be followed by prose so an exemption explains itself, as in
/// `// coments:allow: drops every capability from the helper`. Only the marker
/// at the start of a comment counts: `// coments:allowance` and a `coments:allow`
/// mentioned mid-sentence are ordinary comments.
fn allow_reason(src: &str) -> Option<&str> {
    src.lines().find_map(|line| {
        let rest = line.trim().strip_prefix("// coments:allow")?;
        match rest.chars().next() {
            None => Some(""),
            Some(sep) if !sep.is_alphanumeric() => Some(
                rest.trim_start_matches([' ', '\t', ':', '\u{2014}', '-'])
                    .trim(),
            ),
            Some(_) => None,
        }
    })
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
