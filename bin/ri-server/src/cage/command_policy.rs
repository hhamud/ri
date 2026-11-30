//! Cage-level bash command policy that blocks shell file-op and aggregation
//! shortcuts (`cat`, `head`, `tail`, `nl`, `sed`, `awk`, `grep`, `rg`, `find`,
//! `fd`, `ls`, `tree`, `wc`, `echo >`, heredoc `cat >`, `find -exec cat/wc`,
//! `xargs cat/wc/grep`, and loops/command substitutions wrapping them) and
//! redirects the model to the fast in-cage native tools (`read`, `write`,
//! `edit`, `find`, `grep`).
//!
//! Legitimate downstream pipe filters on build/test/system output (e.g.
//! `cargo test 2>&1 | tail -n 30`, `git log | grep fix`, `git log | wc -l`,
//! `ps aux | awk ...`) are allowed so builds, tests, git, and diagnostics
//! remain unaffected.

use std::path::Path;

const MAX_NESTING_DEPTH: usize = 8;

/// A denied shell command with the exact native tool replacement message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockedFileCommand {
    pub command: String,
    pub message: String,
}

/// Inspect a `bash` command string before spawning the shell.
///
/// Returns `Ok(())` if the command is allowed, or `Err(BlockedFileCommand)`
/// with a `[ri-cage]` policy denial naming the exact native tool to use.
pub fn check_bash_command(command: &str) -> Result<(), BlockedFileCommand> {
    if std::env::var("RI_CAGE_ALLOW_SHELL_FILE_OPS").as_deref() == Ok("1") {
        return Ok(());
    }
    check_bash_command_strict(command)
}

/// Unconditional checker (ignores `RI_CAGE_ALLOW_SHELL_FILE_OPS`, used directly
/// in unit tests and by [`check_bash_command`]).
pub fn check_bash_command_strict(command: &str) -> Result<(), BlockedFileCommand> {
    check_bash_command_inner(command, 0)
}

fn check_bash_command_inner(command: &str, depth: usize) -> Result<(), BlockedFileCommand> {
    if depth >= MAX_NESTING_DEPTH {
        return Ok(());
    }
    for pipeline in split_pipelines(command) {
        check_pipeline(&pipeline, depth)?;
    }
    Ok(())
}

fn check_pipeline(pipeline: &str, depth: usize) -> Result<(), BlockedFileCommand> {
    // Recursively inspect any `$(...)`, backtick `` `...` ``, or process
    // substitution `<(...)` / `>(...)` embedded in the pipeline (outside
    // single quotes).
    for inner in extract_command_substitutions(pipeline) {
        check_bash_command_inner(&inner, depth + 1)?;
    }

    let stages = split_pipe_stages(pipeline);
    if stages.is_empty() {
        return Ok(());
    }

    let mut stage0_name: Option<String> = None;

    for (idx, stage) in stages.iter().enumerate() {
        let tokens = tokenize_stage(stage);
        let Some((cmd_raw, args, has_file_redirect)) = extract_command(&tokens) else {
            continue;
        };
        let cmd = command_basename(&cmd_raw);

        // Unwrap nested `bash -c '...'` / `sh -c '...'` invocations.
        if matches!(cmd, "bash" | "sh" | "zsh") {
            if let Some(inner) = extract_shell_c_arg(&args) {
                check_bash_command_inner(&inner, depth + 1)?;
            }
        }

        if idx == 0 {
            stage0_name = Some(cmd.to_string());
            check_stage0_command(cmd, &args, has_file_redirect)?;
        } else {
            check_downstream_stage(cmd, &args, stage0_name.as_deref())?;
        }
    }

    Ok(())
}

fn check_stage0_command(
    cmd: &str,
    args: &[String],
    has_file_redirect: bool,
) -> Result<(), BlockedFileCommand> {
    match cmd {
        "cat" => {
            if has_file_redirect {
                return Err(blocked(
                    cmd,
                    "use the `write` tool to create or overwrite files (or `edit` for partial changes) instead of `cat >` / heredocs in `bash`",
                ));
            }
            return Err(blocked(
                cmd,
                "use the `read` tool (supports `offset`/`limit` and batch `files`) instead of `cat` in `bash`",
            ));
        }
        "head" | "tail" | "nl" | "less" | "more" | "bat" | "tac" => {
            return Err(blocked(
                cmd,
                "use the `read` tool with `offset` and `limit` (1-indexed line numbers, zero truncation) instead of `head`/`tail`/`nl`/`less` in `bash`",
            ));
        }
        "sed" => {
            if has_inplace_flag(args) {
                return Err(blocked(
                    cmd,
                    "use the `edit` tool (atomic search-and-replace with unified diff) instead of `sed -i` in `bash`",
                ));
            }
            return Err(blocked(
                cmd,
                "use the `read` tool (`offset`/`limit`) to view line ranges or the `edit` tool for replacements instead of `sed` in `bash`",
            ));
        }
        "awk" | "gawk" | "mawk" | "nawk" | "ed" | "ex" => {
            return Err(blocked(
                cmd,
                "use the `read`, `grep`, or `edit` tools instead of `awk`/`ed` for file inspection or editing in `bash`",
            ));
        }
        "perl" if has_inplace_flag(args) => {
            return Err(blocked(
                cmd,
                "use the `edit` tool (atomic replacements with unified diff) instead of `perl -i` in `bash`",
            ));
        }
        "grep" | "egrep" | "fgrep" | "rg" | "ripgrep" | "ag" | "ack" => {
            return Err(blocked(
                cmd,
                "use the `grep` tool (in-RAM cache-aligned trigram + SIMD search; supports literal, regex, multi-pattern `patterns`, `path`, `glob`, and `definitions_only`) instead of shell `grep`/`rg` in `bash`",
            ));
        }
        "ls" | "dir" | "vdir" | "tree" => {
            return Err(blocked(
                cmd,
                "use the `find` tool (supports `path`, batch `paths: [...]`, `depth: 1` for shallow listings, `mode: \"dirs\"`, `mode: \"stats\"`, and `include_stats: true`) instead of `ls`/`tree` in `bash`; use `stat` only if you need raw file permissions or timestamps",
            ));
        }
        "wc" => {
            return Err(blocked(
                cmd,
                "use the `find` tool with `include_stats: true` (exact per-file line counts and sizes) or `mode: \"stats\"` (per-directory file/line/byte totals from RAM in <1ms) instead of `wc` in `bash`",
            ));
        }
        "find" | "fd" | "fdfind" => {
            check_find_command(cmd, args)?;
        }
        "xargs" => {
            check_xargs_target(args)?;
        }
        "tee" => {
            return Err(blocked(
                cmd,
                "use the `write` tool to create or overwrite files instead of `tee` in `bash`",
            ));
        }
        "echo" | "printf" if has_file_redirect => {
            return Err(blocked(
                cmd,
                "use the `write` or `edit` tool to write files instead of `echo`/`printf` redirection in `bash`",
            ));
        }
        _ => {}
    }
    Ok(())
}

fn check_downstream_stage(
    cmd: &str,
    args: &[String],
    stage0: Option<&str>,
) -> Result<(), BlockedFileCommand> {
    if cmd == "sed" && has_inplace_flag(args) {
        return Err(blocked(
            cmd,
            "use the `edit` tool instead of `sed -i` in `bash`",
        ));
    }
    if cmd == "perl" && has_inplace_flag(args) {
        return Err(blocked(
            cmd,
            "use the `edit` tool instead of `perl -i` in `bash`",
        ));
    }
    if cmd == "tee" && matches!(stage0, Some("echo" | "printf" | "cat")) {
        return Err(blocked(
            cmd,
            "use the `write` tool instead of piping into `tee` in `bash`",
        ));
    }
    if cmd == "xargs" {
        check_xargs_target(args)?;
    }
    Ok(())
}

/// Allow destructive/maintenance `find ... -delete` or `find ... -exec rm/chmod/rustfmt`,
/// while blocking file discovery and any `-exec` wrapping read/search/count/edit tools
/// (e.g. `find . -name '*.rs' -exec cat {} + | wc -l`).
fn check_find_command(cmd: &str, args: &[String]) -> Result<(), BlockedFileCommand> {
    let mut has_delete = false;
    let mut has_allowed_exec = false;

    let mut i = 0usize;
    while i < args.len() {
        let a = args[i].as_str();
        if a == "-delete" {
            has_delete = true;
            i += 1;
            continue;
        }
        let is_exec_flag = matches!(a, "-exec" | "-execdir" | "-ok" | "-okdir")
            || (matches!(cmd, "fd" | "fdfind")
                && matches!(a, "-x" | "-X" | "--exec" | "--exec-batch"));
        if is_exec_flag {
            let mut target_idx = i + 1;
            while target_idx < args.len()
                && matches!(
                    args[target_idx].as_str(),
                    "env" | "command" | "nohup" | "nice"
                )
            {
                target_idx += 1;
            }
            if let Some(target_raw) = args.get(target_idx) {
                let target = command_basename(target_raw);
                if is_blocked_batch_target(target, &args[target_idx + 1..]) {
                    return Err(blocked(
                        cmd,
                        &format!(
                            "use the native `find` (`mode: \"stats\"`, `include_stats: true`), `grep`, `read`, or `edit` tools instead of `{cmd} {a} {target}` in `bash`"
                        ),
                    ));
                }
                has_allowed_exec = true;
            }
            i = target_idx.saturating_add(1);
            continue;
        }
        i += 1;
    }

    if !has_delete && !has_allowed_exec {
        return Err(blocked(
            cmd,
            "use the `find` tool (sub-millisecond indexed fuzzy, glob, regex, `mode: \"dirs\"`, `mode: \"stats\"`, `depth`, and batch `paths`) instead of shell `find`/`fd` in `bash`",
        ));
    }
    Ok(())
}

/// Inspect `xargs <flags> <target> <target_args...>` and block file inspection,
/// search, counting, and in-place editing targets while allowing maintenance
/// commands like `xargs rm` or `xargs rustfmt`.
fn check_xargs_target(args: &[String]) -> Result<(), BlockedFileCommand> {
    let Some((target_raw, target_args)) = extract_xargs_command(args) else {
        return Ok(());
    };
    let target = command_basename(target_raw);
    if is_blocked_batch_target(target, target_args) {
        return Err(blocked(
            "xargs",
            &format!(
                "use the native `find` (`mode: \"stats\"`, `include_stats: true`), `grep`, `read`, or `edit` tools instead of `xargs {target}` in `bash`"
            ),
        ));
    }
    Ok(())
}

fn extract_xargs_command(args: &[String]) -> Option<(&str, &[String])> {
    let mut i = 0usize;
    while i < args.len() {
        let a = args[i].as_str();
        if a == "--" {
            i += 1;
            break;
        }
        if !a.starts_with('-') || a == "-" {
            break;
        }
        // Long flags with optional separate value.
        if a.starts_with("--") {
            let takes_arg = matches!(
                a,
                "--max-args"
                    | "--max-lines"
                    | "--max-procs"
                    | "--max-chars"
                    | "--replace"
                    | "--delimiter"
                    | "--eof"
                    | "--arg-file"
                    | "--process-slot-var"
            );
            i += if takes_arg { 2 } else { 1 };
            continue;
        }
        // Short flags that consume the next argument when not attached (`-n 1` vs `-n1`).
        let takes_separate_arg = matches!(
            a,
            "-n" | "-L"
                | "-l"
                | "-I"
                | "-J"
                | "-P"
                | "-s"
                | "-d"
                | "-E"
                | "-e"
                | "-a"
                | "-R"
                | "-S"
        );
        i += if takes_separate_arg { 2 } else { 1 };
    }
    while i < args.len() && matches!(args[i].as_str(), "env" | "command" | "nohup" | "nice") {
        i += 1;
    }
    let target = args.get(i)?.as_str();
    Some((target, &args[i + 1..]))
}

fn is_blocked_batch_target(target: &str, target_args: &[String]) -> bool {
    matches!(
        target,
        "cat"
            | "head"
            | "tail"
            | "nl"
            | "less"
            | "more"
            | "bat"
            | "tac"
            | "sed"
            | "awk"
            | "gawk"
            | "mawk"
            | "nawk"
            | "ed"
            | "ex"
            | "grep"
            | "egrep"
            | "fgrep"
            | "rg"
            | "ripgrep"
            | "ag"
            | "ack"
            | "wc"
            | "ls"
            | "dir"
            | "vdir"
            | "tree"
            | "find"
            | "fd"
            | "fdfind"
            | "sh"
            | "bash"
            | "zsh"
    ) || (target == "perl" && has_inplace_flag(target_args))
}

fn blocked(cmd: &str, guidance: &str) -> BlockedFileCommand {
    BlockedFileCommand {
        command: cmd.to_string(),
        message: format!("[ri-cage] bash command `{cmd}` blocked by cage policy: {guidance}."),
    }
}

/// Extract inner shell snippets from `$(...)`, `<(...)`, `>(...)`, and backtick
/// `` `...` `` command substitutions outside single quotes. Skips `$((...))`
/// arithmetic expansions.
fn extract_command_substitutions(input: &str) -> Vec<String> {
    let mut out = Vec::new();
    let chars: Vec<char> = input.chars().collect();
    let mut i = 0usize;
    let mut in_single = false;
    let mut in_double = false;

    while i < chars.len() {
        let c = chars[i];
        if in_single {
            if c == '\'' {
                in_single = false;
            }
            i += 1;
            continue;
        }
        if c == '\\' {
            i += 2;
            continue;
        }
        if c == '\'' && !in_double {
            in_single = true;
            i += 1;
            continue;
        }
        if c == '"' {
            in_double = !in_double;
            i += 1;
            continue;
        }

        // `$(...)` command substitution (skip `$((...))` arithmetic expansion).
        if c == '$' && chars.get(i + 1) == Some(&'(') {
            if chars.get(i + 2) == Some(&'(') {
                i = skip_balanced_parens(&chars, i + 1);
                continue;
            }
            let (inner, next_i) = read_balanced_paren_inner(&chars, i + 2);
            if !inner.trim().is_empty() {
                out.push(inner);
            }
            i = next_i;
            continue;
        }

        // Process substitutions `<(...)` and `>(...)` outside double quotes.
        if !in_double && (c == '<' || c == '>') && chars.get(i + 1) == Some(&'(') {
            let (inner, next_i) = read_balanced_paren_inner(&chars, i + 2);
            if !inner.trim().is_empty() {
                out.push(inner);
            }
            i = next_i;
            continue;
        }

        // Backtick `` `...` `` command substitution.
        if c == '`' {
            let mut inner = String::new();
            i += 1;
            while i < chars.len() {
                if chars[i] == '\\' && i + 1 < chars.len() {
                    let next = chars[i + 1];
                    if matches!(next, '`' | '$' | '\\') {
                        inner.push(next);
                        i += 2;
                        continue;
                    }
                }
                if chars[i] == '`' {
                    i += 1;
                    break;
                }
                inner.push(chars[i]);
                i += 1;
            }
            if !inner.trim().is_empty() {
                out.push(inner);
            }
            continue;
        }

        i += 1;
    }

    out
}

/// Given `start` pointing immediately after an opening `(`, collect everything
/// up to its matching `)`, respecting nested parentheses and quotes.
fn read_balanced_paren_inner(chars: &[char], start: usize) -> (String, usize) {
    let mut inner = String::new();
    let mut i = start;
    let mut depth = 1usize;
    let mut in_single = false;
    let mut in_double = false;

    while i < chars.len() {
        let c = chars[i];
        if in_single {
            if c == '\'' {
                in_single = false;
            }
            inner.push(c);
            i += 1;
            continue;
        }
        if c == '\\' && i + 1 < chars.len() {
            inner.push(c);
            inner.push(chars[i + 1]);
            i += 2;
            continue;
        }
        if c == '\'' && !in_double {
            in_single = true;
            inner.push(c);
            i += 1;
            continue;
        }
        if c == '"' {
            in_double = !in_double;
            inner.push(c);
            i += 1;
            continue;
        }
        if !in_double {
            if c == '(' {
                depth += 1;
            } else if c == ')' {
                depth -= 1;
                if depth == 0 {
                    return (inner, i + 1);
                }
            }
        }
        inner.push(c);
        i += 1;
    }

    (inner, i)
}

fn skip_balanced_parens(chars: &[char], open_idx: usize) -> usize {
    let (_, next_i) = read_balanced_paren_inner(chars, open_idx + 1);
    next_i
}

/// Split a shell script into top-level pipelines separated by `&&`, `||`, `;`,
/// `&`, or unquoted newlines, skipping heredoc bodies (`<<EOF ... EOF`) and
/// keeping `$(...)` / `<(...)` / `>(...)` spans intact for recursive inspection.
fn split_pipelines(input: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut in_backtick = false;
    let mut escaped = false;
    let mut subshell_depth = 0usize;
    let mut subst_depth = 0usize;
    let mut pending_heredocs: Vec<String> = Vec::new();

    let lines: Vec<&str> = input.lines().collect();
    let mut line_idx = 0usize;

    while line_idx < lines.len() {
        let line = lines[line_idx];
        line_idx += 1;

        // If inside a heredoc body, consume lines until the matching delimiter.
        if let Some(delim) = pending_heredocs.first() {
            if line.trim() == delim.as_str() {
                pending_heredocs.remove(0);
            }
            continue;
        }

        let chars: Vec<char> = line.chars().collect();
        let mut i = 0usize;
        while i < chars.len() {
            let c = chars[i];
            if escaped {
                cur.push(c);
                escaped = false;
                i += 1;
                continue;
            }
            if c == '\\' && !in_single {
                cur.push(c);
                escaped = true;
                i += 1;
                continue;
            }
            if c == '\'' && !in_double && !in_backtick {
                in_single = !in_single;
                cur.push(c);
                i += 1;
                continue;
            }
            if c == '"' && !in_single && !in_backtick {
                in_double = !in_double;
                cur.push(c);
                i += 1;
                continue;
            }
            if c == '`' && !in_single {
                in_backtick = !in_backtick;
                cur.push(c);
                i += 1;
                continue;
            }

            if !in_single && !in_double && !in_backtick {
                // Stop scanning at shell comment outside quotes/substitutions.
                if c == '#' && subst_depth == 0 && (i == 0 || chars[i - 1].is_whitespace()) {
                    break;
                }
                // Detect heredoc operator `<<` (not `<<<` here-string).
                if c == '<'
                    && subst_depth == 0
                    && chars.get(i + 1) == Some(&'<')
                    && chars.get(i + 2) != Some(&'<')
                {
                    cur.push('<');
                    cur.push('<');
                    i += 2;
                    if chars.get(i) == Some(&'-') {
                        cur.push('-');
                        i += 1;
                    }
                    while i < chars.len() && chars[i].is_whitespace() {
                        cur.push(chars[i]);
                        i += 1;
                    }
                    let mut delim = String::new();
                    while i < chars.len()
                        && !chars[i].is_whitespace()
                        && !matches!(chars[i], ';' | '&' | '|' | ')' | '(')
                    {
                        let dc = chars[i];
                        cur.push(dc);
                        if dc != '\'' && dc != '"' && dc != '\\' {
                            delim.push(dc);
                        }
                        i += 1;
                    }
                    if !delim.is_empty() {
                        pending_heredocs.push(delim);
                    }
                    continue;
                }

                // Track `$(`, `<(`, `>(` substitution depth so inner `;`/`&&` stay grouped.
                if (c == '$' || c == '<' || c == '>') && chars.get(i + 1) == Some(&'(') {
                    subst_depth += 1;
                    cur.push(c);
                    cur.push('(');
                    i += 2;
                    continue;
                }

                if c == '(' {
                    if subst_depth > 0 {
                        subst_depth += 1;
                        cur.push(c);
                        i += 1;
                        continue;
                    }
                    // Unwrap standalone subshell `( cmd )` by keeping inner text.
                    if cur.trim().is_empty() {
                        subshell_depth += 1;
                        i += 1;
                        continue;
                    }
                    subst_depth += 1;
                    cur.push(c);
                    i += 1;
                    continue;
                }
                if c == ')' {
                    if subst_depth > 0 {
                        subst_depth -= 1;
                        cur.push(c);
                        i += 1;
                        continue;
                    }
                    if subshell_depth > 0 {
                        subshell_depth -= 1;
                        i += 1;
                        continue;
                    }
                }

                // Command separators only split at top-level (not inside `$(...)`).
                if subst_depth == 0 {
                    if c == ';' {
                        push_non_empty(&mut out, &mut cur);
                        i += 1;
                        continue;
                    }
                    if c == '&' && chars.get(i + 1) == Some(&'&') {
                        push_non_empty(&mut out, &mut cur);
                        i += 2;
                        continue;
                    }
                    if c == '|' && chars.get(i + 1) == Some(&'|') {
                        push_non_empty(&mut out, &mut cur);
                        i += 2;
                        continue;
                    }
                    if c == '&'
                        && chars.get(i + 1) != Some(&'>')
                        && i > 0
                        && !matches!(chars[i - 1], '>' | '<' | '|')
                    {
                        push_non_empty(&mut out, &mut cur);
                        i += 1;
                        continue;
                    }
                }
            }

            cur.push(c);
            i += 1;
        }

        // End of line acts as command separator when outside quotes/substitutions
        // and not line-continued.
        if !in_single && !in_double && !in_backtick && subst_depth == 0 && !escaped {
            push_non_empty(&mut out, &mut cur);
        } else {
            cur.push('\n');
            escaped = false;
        }
    }

    push_non_empty(&mut out, &mut cur);
    out
}

fn push_non_empty(out: &mut Vec<String>, cur: &mut String) {
    let trimmed = cur.trim();
    if !trimmed.is_empty() {
        out.push(trimmed.to_string());
    }
    cur.clear();
}

/// Split a single pipeline into stages separated by `|` or `|&`.
fn split_pipe_stages(pipeline: &str) -> Vec<String> {
    let mut stages = Vec::new();
    let mut cur = String::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut in_backtick = false;
    let mut escaped = false;
    let mut paren_depth = 0usize;

    let chars: Vec<char> = pipeline.chars().collect();
    let mut i = 0usize;
    while i < chars.len() {
        let c = chars[i];
        if escaped {
            cur.push(c);
            escaped = false;
            i += 1;
            continue;
        }
        if c == '\\' && !in_single {
            cur.push(c);
            escaped = true;
            i += 1;
            continue;
        }
        if c == '\'' && !in_double && !in_backtick {
            in_single = !in_single;
            cur.push(c);
            i += 1;
            continue;
        }
        if c == '"' && !in_single && !in_backtick {
            in_double = !in_double;
            cur.push(c);
            i += 1;
            continue;
        }
        if c == '`' && !in_single {
            in_backtick = !in_backtick;
            cur.push(c);
            i += 1;
            continue;
        }
        if !in_single && !in_double && !in_backtick {
            if c == '(' {
                paren_depth += 1;
            } else if c == ')' {
                paren_depth = paren_depth.saturating_sub(1);
            } else if c == '|' && paren_depth == 0 {
                push_non_empty(&mut stages, &mut cur);
                if chars.get(i + 1) == Some(&'&') {
                    i += 2;
                } else {
                    i += 1;
                }
                continue;
            }
        }
        cur.push(c);
        i += 1;
    }
    push_non_empty(&mut stages, &mut cur);
    stages
}

#[derive(Debug, Clone)]
enum Token {
    Word(String),
    RedirectOut(Option<String>),
}

/// Minimal quote-aware tokenizer that separates words and stdout file redirects.
fn tokenize_stage(stage: &str) -> Vec<Token> {
    let mut tokens = Vec::new();
    let chars: Vec<char> = stage.chars().collect();
    let mut i = 0usize;

    while i < chars.len() {
        while i < chars.len() && chars[i].is_whitespace() {
            i += 1;
        }
        if i >= chars.len() {
            break;
        }

        // Check for stdout redirection `>`, `>>`, `1>`, `1>>`, `&>`, `&>>`.
        // Ignore stderr redirects (`2>`, `2>>`) and fd duplications (`>&2`, `1>&2`).
        if let Some((is_stdout_file, advance)) = match_redirect_op(&chars, i) {
            i += advance;
            while i < chars.len() && chars[i].is_whitespace() {
                i += 1;
            }
            let (target, next_i) = read_word(&chars, i);
            i = next_i;
            if is_stdout_file {
                tokens.push(Token::RedirectOut(if target.is_empty() {
                    None
                } else {
                    Some(target)
                }));
            }
            continue;
        }

        // Skip input/heredoc redirect operators (`<`, `<<`, `<<<`) and their target word,
        // unless it is a `<(...)` process substitution.
        if chars[i] == '<' && chars.get(i + 1) != Some(&'(') {
            while i < chars.len() && chars[i] == '<' {
                i += 1;
            }
            if chars.get(i) == Some(&'-') {
                i += 1;
            }
            while i < chars.len() && chars[i].is_whitespace() {
                i += 1;
            }
            let (_, next_i) = read_word(&chars, i);
            i = next_i;
            continue;
        }

        let (word, next_i) = read_word(&chars, i);
        i = next_i;
        if !word.is_empty() {
            tokens.push(Token::Word(word));
        }
    }

    tokens
}

/// Returns `Some((is_stdout_to_file, op_len))` if `chars[i..]` starts a `>` redirect.
fn match_redirect_op(chars: &[char], i: usize) -> Option<(bool, usize)> {
    let c = chars[i];
    if c == '>' {
        if chars.get(i + 1) == Some(&'(') {
            return None; // `>(...)` process substitution
        }
        if chars.get(i + 1) == Some(&'&') {
            return Some((false, 2)); // >&2 fd dup
        }
        let len = if chars.get(i + 1) == Some(&'>') { 2 } else { 1 };
        return Some((true, len));
    }
    if c == '&' && chars.get(i + 1) == Some(&'>') {
        let len = if chars.get(i + 2) == Some(&'>') { 3 } else { 2 };
        return Some((true, len));
    }
    if c.is_ascii_digit() && chars.get(i + 1) == Some(&'>') {
        let is_stdout = c == '1';
        if chars.get(i + 2) == Some(&'&') {
            return Some((false, 3)); // 2>&1, 1>&2
        }
        let len = if chars.get(i + 2) == Some(&'>') { 3 } else { 2 };
        return Some((is_stdout, len));
    }
    None
}

fn read_word(chars: &[char], start: usize) -> (String, usize) {
    let mut word = String::new();
    let mut i = start;
    let mut in_single = false;
    let mut in_double = false;
    let mut paren_depth = 0usize;

    while i < chars.len() {
        let c = chars[i];
        if !in_single && !in_double {
            if paren_depth == 0 && (c.is_whitespace() || c == '>' || c == '<') {
                // Keep `<(` and `>(` together as a single word.
                if !((c == '<' || c == '>') && chars.get(i + 1) == Some(&'(')) {
                    break;
                }
            }
            if c == '\\' && i + 1 < chars.len() {
                word.push(chars[i + 1]);
                i += 2;
                continue;
            }
            if c == '\'' {
                in_single = true;
                i += 1;
                continue;
            }
            if c == '"' {
                in_double = true;
                i += 1;
                continue;
            }
            if c == '(' {
                paren_depth += 1;
            } else if c == ')' {
                paren_depth = paren_depth.saturating_sub(1);
            }
            word.push(c);
            i += 1;
        } else if in_single {
            if c == '\'' {
                in_single = false;
            } else {
                word.push(c);
            }
            i += 1;
        } else {
            if c == '\\' && i + 1 < chars.len() {
                word.push(chars[i + 1]);
                i += 2;
                continue;
            }
            if c == '"' {
                in_double = false;
            } else {
                word.push(c);
            }
            i += 1;
        }
    }
    (word, i)
}

/// Extract `(command, args, has_non_dev_file_redirect)` from stage tokens,
/// skipping leading env assignments (`FOO=1`), shell control-flow keywords
/// (`do`, `then`, `else`, `elif`, `if`, `while`, `until`, `{`), and wrapper
/// keywords (`command`, `env`, `time`, `nice`, `exec`, `builtin`, `!`, `sudo`).
fn extract_command(tokens: &[Token]) -> Option<(String, Vec<String>, bool)> {
    let mut words: Vec<&str> = Vec::new();
    let mut has_file_redirect = false;

    for tok in tokens {
        match tok {
            Token::Word(w) => words.push(w.as_str()),
            Token::RedirectOut(target) => {
                if let Some(path) = target {
                    if !path.starts_with("/dev/") {
                        has_file_redirect = true;
                    }
                }
            }
        }
    }

    let mut idx = 0usize;
    while idx < words.len() {
        let w = words[idx];
        if is_env_assignment(w)
            || matches!(
                w,
                "!" | "time"
                    | "command"
                    | "builtin"
                    | "exec"
                    | "do"
                    | "then"
                    | "else"
                    | "elif"
                    | "if"
                    | "while"
                    | "until"
                    | "{"
                    | "}"
            )
        {
            idx += 1;
            continue;
        }
        if matches!(w, "env" | "nice" | "sudo" | "nohup") {
            idx += 1;
            // Skip wrapper flags like `env -u FOO` or `nice -n 10`.
            while idx < words.len()
                && (words[idx].starts_with('-') || is_env_assignment(words[idx]))
            {
                idx += 1;
            }
            continue;
        }
        break;
    }

    let cmd = (*words.get(idx)?).to_string();
    let args = words[idx + 1..].iter().map(|s| (*s).to_string()).collect();
    Some((cmd, args, has_file_redirect))
}

fn is_env_assignment(word: &str) -> bool {
    let Some((name, _)) = word.split_once('=') else {
        return false;
    };
    !name.is_empty()
        && name
            .bytes()
            .enumerate()
            .all(|(i, b)| b == b'_' || b.is_ascii_alphabetic() || (i > 0 && b.is_ascii_digit()))
}

fn command_basename(cmd: &str) -> &str {
    Path::new(cmd)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(cmd)
}

fn has_inplace_flag(args: &[String]) -> bool {
    for arg in args {
        if arg == "--" {
            break;
        }
        if arg == "-i" || arg == "--in-place" || arg.starts_with("--in-place=") {
            return true;
        }
        // Combined short flags like `-ni`, `-pi`, `-i.bak`, `-i''`.
        if arg.starts_with('-') && !arg.starts_with("--") && arg.len() > 1 {
            let flags = &arg[1..];
            if flags.starts_with('i') || flags.contains('i') {
                return true;
            }
        }
    }
    false
}

fn extract_shell_c_arg(args: &[String]) -> Option<String> {
    let mut i = 0usize;
    while i < args.len() {
        let a = args[i].as_str();
        if a == "-c" || (a.starts_with('-') && !a.starts_with("--") && a.contains('c')) {
            return args.get(i + 1).cloned();
        }
        i += 1;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_real_inkling_session_cat_head_sed_and_heredoc_commands() {
        for cmd in [
            "ls -la && cat workspace context.md 2>/dev/null; ls .ri 2>/dev/null",
            "head -100 README.md",
            "cat Cargo.toml",
            "sed -n '100,250p' README.md",
            "cd /tmp/ctx60 && cat > build.py <<'PY'\nprint('hi')\nPY\npython3 build.py",
            "cd /tmp/ctx60 && sed -i '' 's/budget = 58_000/budget = 59_500/' build.py",
            "/bin/cat Cargo.toml",
            "/usr/bin/sed -n '1,20p' src/main.rs",
            "nl -ba src/main.rs",
            "tail -n 40 Cargo.toml",
            "grep -rn 'CageCoordinator' .",
            "rg 'CageCoordinator' ri-server-host/",
            "find . -name '*.rs'",
            "fd session",
            "awk '{print $1}' Cargo.toml",
            "printf 'pub fn a() {}' > src/a.rs",
            "echo 'hello' > notes.txt",
            "echo 'hello' | tee notes.txt",
            "perl -pi -e 's/foo/bar/g' src/main.rs",
            "bash -c 'cat Cargo.toml'",
        ] {
            let err = check_bash_command_strict(cmd)
                .expect_err(&format!("expected command to be blocked: {cmd}"));
            assert!(err.message.starts_with("[ri-cage] bash command"), "{err:?}");
        }
    }

    #[test]
    fn blocks_real_deepseek_session_aggregation_loops_ls_wc_and_substitutions() {
        for cmd in [
            // Exact DeepSeek session 265f3c4c loop that previously bypassed policy via $(...) + find -exec cat
            "for d in */; do n=$(find \"$d\" -name '*.rs' | wc -l); l=$(find \"$d\" -name '*.rs' -exec cat {} + | wc -l); printf '%-24s %4d %7d\\n' \"$d\" \"$n\" \"$l\"; done",
            // Direct find -exec inspection bypasses
            "find . -name '*.rs' -exec cat {} + | wc -l",
            "find . -name '*.rs' -exec wc -l {} +",
            "find . -name '*.rs' -exec grep -n 'foo' {} +",
            "fd -e rs -X wc -l",
            // Multi-directory ls and loop wrappers
            "ls -1 ri-engine ri-server-host",
            "ls -la docs ri-cage",
            "tree -L 2",
            "for d in ri-engine/src ri-server-host/src; do echo \"=== $d ===\"; ls -1 \"$d\"; done",
            "{ ls -1 src; }",
            // Stage-0 wc
            "wc -l Cargo.toml ri-engine/src/lib.rs",
            "while read -r f; do wc -l \"$f\"; done < files.txt",
            // xargs wrapping blocked read/search/count/edit tools
            "git ls-files '*.rs' | xargs wc -l",
            "git ls-files '*.rs' | xargs cat",
            "git ls-files '*.rs' | xargs -n 1 grep -n 'CageCoordinator'",
            "git ls-files '*.rs' | xargs sed -i '' 's/a/b/'",
            // Command substitutions & conditionals
            "echo \"$(cat Cargo.toml)\"",
            "echo `cat Cargo.toml`",
            "diff <(cat a.rs) <(cat b.rs)",
            "if grep -q 'foo' Cargo.toml; then echo yes; fi",
        ] {
            let err = check_bash_command_strict(cmd)
                .expect_err(&format!("expected DeepSeek/bypass command to be blocked: {cmd}"));
            assert!(
                err.message.starts_with("[ri-cage] bash command"),
                "{err:?}"
            );
        }
    }

    #[test]
    fn allows_legitimate_build_test_git_and_pipe_filter_commands() {
        for cmd in [
            "cargo test -p ri-cage-worker 2>&1 | tail -n 30",
            "cargo clippy --all-targets 2>&1 | grep -E 'error|warning' | head -20",
            "git status --short",
            "git log -n 10 --oneline | grep perf",
            "git log --oneline | wc -l",
            "git diff HEAD~1 | head -n 50",
            "git ls-files '*.rs' | xargs rustfmt --check",
            "ps -A -o pid,%cpu,rss,command | grep -E 'splash|pid' | grep -v grep",
            "memory_pressure | tail -1",
            "lsof -p 38153 2>/dev/null | awk '$4 ~ /^[012]/ {print $4, $9}' | head",
            "stat Cargo.toml",
            "echo 'running tests...' && cargo test",
            "echo 'ok' > /dev/null",
            "echo '$(cat Cargo.toml)'",
            "count=$((1 + 2)) && echo $count",
            "for crate in ri-cage-abi ri-cage-worker; do cargo test -p \"$crate\"; done",
            "find /tmp/scratch -name '*.tmp' -delete",
            "find /tmp/scratch -name '*.tmp' -exec rm -f {} +",
            "uv run pytest -k test_cache",
            "gh pr list --limit 5",
            "python3 -c 'print(1 + 1)'",
        ] {
            check_bash_command_strict(cmd).unwrap_or_else(|e| {
                panic!("expected command to be allowed: {cmd}\nblocked: {e:?}")
            });
        }
    }
}
