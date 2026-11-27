//! SSH transport for workspaces rooted on another machine.
//!
//! A person adds a remote workspace in two steps: they supply the `ssh`
//! command that reaches the machine, and then pick a folder from a listing of
//! that machine's directories. Both steps run the command here, server-side,
//! the same way the GitHub integration runs `git`: trusted server code, not a
//! model-driven tool call, so it is outside the cage.
//!
//! # Why the command is parsed, not executed through a shell
//!
//! The supplied command is split into argv exactly the way a POSIX shell would
//! split words, but nothing is expanded and nothing is evaluated. Anything that
//! only means something to a shell — `;`, `|`, `$(…)`, `~`, globs — is
//! rejected with an explanation rather than being handed to `/bin/sh`. Options
//! that would run a *local* command (`-o ProxyCommand`, `-o LocalCommand`,
//! `-F`, `-E`, `-O`) are rejected for the same reason: the only local process
//! this module may start is `ssh` itself.
//!
//! The remote command is always one fixed POSIX script, passed through
//! `sh -c` so the remote login shell (bash, zsh, fish, …) never sees it,
//! with every user-supplied path single-quoted.

use std::time::Duration;

use ri_sdk::protocol::workspace::ServerDirectoryEntry;

/// How long one round trip may take. ssh's own connect timeout is shorter;
/// this bounds a hang after the connection is up.
const TIMEOUT: Duration = Duration::from_secs(20);
/// stdout is a directory listing; anything larger is not a listing.
const MAX_OUTPUT_BYTES: usize = 1 << 20;
/// A folder with more children than this is not pickable in a modal anyway.
const MAX_ENTRIES: usize = 1000;
/// stderr is shown in the desktop modal, so it is trimmed to a sentence.
const MAX_ERROR_CHARS: usize = 400;

/// Line prefixes the remote listing script emits before `ls` output.
const HOME_PREFIX: &str = "RIHOME ";
const PWD_PREFIX: &str = "RIPWD ";

/// Why a remote operation did not produce an answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoteError {
    /// The supplied command is not an `ssh` invocation this server will run.
    InvalidCommand(String),
    /// ssh ran and failed, or the remote machine refused the request.
    Failed(String),
}

impl RemoteError {
    /// Message safe to show in the desktop: never includes argv quoting noise.
    pub fn message(&self) -> &str {
        match self {
            RemoteError::InvalidCommand(message) | RemoteError::Failed(message) => message,
        }
    }
}

impl std::fmt::Display for RemoteError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.message())
    }
}

/// A parsed, validated `ssh` command line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SshCommand {
    argv: Vec<String>,
    target: String,
}

impl SshCommand {
    /// The destination as the person wrote it (`me@build-box`).
    pub fn target(&self) -> &str {
        &self.target
    }
}

/// The remote machine's answer to "list this directory".
#[derive(Debug, Clone, PartialEq)]
pub struct RemoteListing {
    /// Remote home directory (`$HOME` on the far side).
    pub home: String,
    /// Canonical remote path that was listed.
    pub path: String,
    /// Parent of `path`, or None at the remote root.
    pub parent: Option<String>,
    /// Subdirectories, sorted by name. Dot directories are skipped.
    pub entries: Vec<ServerDirectoryEntry>,
}

/// Parse and validate a user-supplied `ssh` command line.
pub fn parse_command(input: &str) -> Result<SshCommand, RemoteError> {
    let argv = tokenize(input)?;
    let Some(program) = argv.first() else {
        return Err(RemoteError::InvalidCommand(
            "Enter an ssh command, for example ssh me@build-box".into(),
        ));
    };
    if program != "ssh" {
        return Err(RemoteError::InvalidCommand(format!(
            "The command must start with `ssh`; found `{program}`"
        )));
    }
    if argv.len() < 2 {
        return Err(RemoteError::InvalidCommand(
            "Add a destination, for example ssh me@build-box".into(),
        ));
    }

    let mut target = None;
    let mut index = 1;
    let mut options_done = false;
    while index < argv.len() {
        let arg = &argv[index];
        if options_done {
            set_target(&mut target, arg)?;
            index += 1;
            continue;
        }
        if arg == "--" {
            options_done = true;
            index += 1;
            continue;
        }
        let Some(option) = arg.strip_prefix('-') else {
            set_target(&mut target, arg)?;
            index += 1;
            continue;
        };
        let mut chars = option.chars();
        let (Some(flag), rest) = (chars.next(), chars.as_str()) else {
            return Err(RemoteError::InvalidCommand(
                "`-` on its own is not a valid ssh option".into(),
            ));
        };
        if VALUE_OPTIONS.contains(flag) {
            // `-p 2222` and `-p2222` both carry a value; for `-o` that value is
            // a configuration setting, and some settings run local commands.
            let (value, consumed) = if rest.is_empty() {
                let Some(value) = argv.get(index + 1) else {
                    return Err(RemoteError::InvalidCommand(format!(
                        "`-{flag}` needs a value"
                    )));
                };
                (value.as_str(), 2)
            } else {
                (rest, 1)
            };
            if let Some(reason) = rejected_value(flag, value) {
                return Err(RemoteError::InvalidCommand(reason));
            }
            index += consumed;
            continue;
        }
        // A cluster of boolean flags (`-Tv`, `-4`). None of the refused flags
        // may hide inside one.
        for flag in option.chars() {
            if matches!(flag, 'F' | 'E' | 'O') {
                return Err(RemoteError::InvalidCommand(refused_flag(flag)));
            }
        }
        index += 1;
    }

    let Some(target) = target else {
        return Err(RemoteError::InvalidCommand(
            "Add a destination, for example ssh me@build-box".into(),
        ));
    };
    Ok(SshCommand { argv, target })
}

fn set_target(target: &mut Option<String>, arg: &str) -> Result<(), RemoteError> {
    if target.is_some() {
        return Err(RemoteError::InvalidCommand(
            "Give one destination only; the folder is picked from the listing, not typed here"
                .into(),
        ));
    }
    *target = Some(arg.to_string());
    Ok(())
}

/// ssh flags that take a value, either attached (`-p2222`) or as the next
/// word (`-p 2222`). Boolean flags are absent, so `-p` is never mistaken for
/// the destination.
const VALUE_OPTIONS: &str = "BbcdEeFIiJLlmoOpQRSWw";

fn refused_flag(flag: char) -> String {
    format!("`-{flag}` is not allowed: it changes ssh's local configuration or control channel")
}

/// Refuse an ssh option value that would make the *local* machine run or write
/// something (`-o ProxyCommand=`, `-o LocalCommand=`, `-F`, `-E`, `-O`).
fn rejected_value(flag: char, value: &str) -> Option<String> {
    match flag {
        'F' | 'E' | 'O' => Some(refused_flag(flag)),
        'o' => {
            let setting = value.trim().to_ascii_lowercase();
            let denied = [
                "proxycommand",
                "localcommand",
                "permitlocalcommand",
                "knownhostscommand",
                "match",
                "include",
            ];
            denied
                .iter()
                .any(|name| setting.starts_with(name))
                .then(|| {
                    format!(
                        "`-o {value}` is not allowed: it runs commands on this machine instead of the remote one"
                    )
                })
        }
        _ => None,
    }
}

/// Split a command line into words like a shell would, without expanding
/// anything. Quotes group; shell syntax in bare words is refused.
fn tokenize(input: &str) -> Result<Vec<String>, RemoteError> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut started = false;
    let mut quote: Option<char> = None;

    for c in input.trim().chars() {
        match quote {
            Some(open) => {
                if c == open {
                    quote = None;
                } else if c == '\n' || c == '\r' || c == '\0' {
                    return Err(RemoteError::InvalidCommand(
                        "The command must stay on one line".into(),
                    ));
                } else {
                    word.push(c);
                }
                started = true;
            }
            None => match c {
                '\'' | '"' => {
                    quote = Some(c);
                    started = true;
                }
                ' ' | '\t' => {
                    if started {
                        words.push(std::mem::take(&mut word));
                        started = false;
                    }
                }
                '\n' | '\r' => {
                    return Err(RemoteError::InvalidCommand(
                        "The command must stay on one line".into(),
                    ));
                }
                c if is_bare_char(c) => {
                    word.push(c);
                    started = true;
                }
                c => {
                    return Err(RemoteError::InvalidCommand(format!(
                        "`{c}` would be interpreted by a shell; quote it or leave it out"
                    )));
                }
            },
        }
    }
    if quote.is_some() {
        return Err(RemoteError::InvalidCommand(
            "The command has an unclosed quote".into(),
        ));
    }
    if started {
        words.push(word);
    }
    Ok(words)
}

/// Characters allowed in an unquoted word: everything a host, path, port or
/// user name needs, and nothing a shell would act on.
fn is_bare_char(c: char) -> bool {
    c.is_ascii_alphanumeric()
        || matches!(
            c,
            '@' | ':' | ',' | '.' | '/' | '=' | '+' | '-' | '_' | '%' | '^'
        )
}

/// Single-quote a value for a POSIX shell. Nothing inside is expanded.
pub fn shell_quote(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('\'');
    for c in value.chars() {
        if c == '\'' {
            out.push_str("'\\''");
        } else {
            out.push(c);
        }
    }
    out.push('\'');
    out
}

/// Lexically normalize an absolute remote path: collapse `//`, drop `.`
/// segments, refuse `..`. Remote paths are never canonicalized locally —
/// they do not exist here.
pub fn clean_remote_path(input: &str) -> Result<String, RemoteError> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err(RemoteError::InvalidCommand("Choose a folder first".into()));
    }
    if !trimmed.starts_with('/') {
        return Err(RemoteError::InvalidCommand(format!(
            "`{trimmed}` is not an absolute path"
        )));
    }
    if trimmed.chars().any(|c| c == '\n' || c == '\r' || c == '\0') {
        return Err(RemoteError::InvalidCommand(
            "The path must stay on one line".into(),
        ));
    }
    let mut segments: Vec<&str> = Vec::new();
    for segment in trimmed.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                return Err(RemoteError::InvalidCommand(
                    "The path may not contain `..`".into(),
                ))
            }
            other => segments.push(other),
        }
    }
    if segments.is_empty() {
        return Ok("/".into());
    }
    Ok(format!("/{}", segments.join("/")))
}

/// Parent of a cleaned remote path; None at the root.
pub fn parent_of(path: &str) -> Option<String> {
    if path.is_empty() || path == "/" {
        return None;
    }
    let trimmed = path.trim_end_matches('/');
    match trimmed.rfind('/') {
        Some(0) => Some("/".into()),
        Some(index) => Some(trimmed[..index].to_string()),
        None => None,
    }
}

fn join_remote(dir: &str, name: &str) -> String {
    if dir == "/" {
        format!("/{name}")
    } else {
        format!("{}/{name}", dir.trim_end_matches('/'))
    }
}

/// The remote script for a listing. `sh -c` keeps the person's login shell out
/// of it; `cd` then `ls -1p` is POSIX on every machine ri can reach.
fn list_script(path: Option<&str>) -> String {
    let target = match path {
        Some(path) => shell_quote(path),
        None => "\"$HOME\"".to_string(),
    };
    format!(
        "cd {target} || exit 3\n\
         printf '{HOME_PREFIX}%s\\n' \"$HOME\"\n\
         printf '{PWD_PREFIX}%s\\n' \"$PWD\"\n\
         ls -1p\n"
    )
}

/// Reject anything that is not a directory listing before it reaches the
/// desktop.
fn parse_listing(stdout: &str) -> Result<RemoteListing, RemoteError> {
    let mut home = None;
    let mut path = None;
    let mut names: Vec<String> = Vec::new();
    for line in stdout.lines() {
        if let Some(value) = line.strip_prefix(HOME_PREFIX) {
            home = Some(value.to_string());
        } else if let Some(value) = line.strip_prefix(PWD_PREFIX) {
            path = Some(value.to_string());
        } else if let Some(name) = line.strip_suffix('/') {
            if name.is_empty() || name == "." || name == ".." || name.starts_with('.') {
                continue;
            }
            if names.len() < MAX_ENTRIES {
                names.push(name.to_string());
            }
        }
    }
    let Some(home) = home else {
        return Err(RemoteError::Failed(
            "The remote machine did not report a home directory".into(),
        ));
    };
    let Some(path) = path else {
        return Err(RemoteError::Failed(
            "The remote machine did not report a working directory".into(),
        ));
    };
    names.sort();
    let entries = names
        .into_iter()
        .map(|name| ServerDirectoryEntry {
            path: join_remote(&path, &name),
            name,
            is_dir: true,
        })
        .collect();
    Ok(RemoteListing {
        parent: parent_of(&path),
        home,
        path,
        entries,
    })
}

/// Run one remote script and return its stdout.
async fn run(command: &SshCommand, script: &str) -> Result<String, RemoteError> {
    let mut argv = command.argv.clone();
    argv.push(format!("sh -c {}", shell_quote(script)));

    let program = argv.remove(0);
    let child = tokio::process::Command::new(program)
        // Options go before the destination; ssh treats everything after the
        // destination as the remote command.
        .args([
            "-T",
            "-o",
            "BatchMode=yes",
            "-o",
            "ConnectTimeout=15",
            "-o",
            "LogLevel=ERROR",
        ])
        .args(argv)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|error| {
            RemoteError::Failed(format!("Could not start ssh on the gateway: {error}"))
        })?;

    let output = match tokio::time::timeout(TIMEOUT, child.wait_with_output()).await {
        Ok(Ok(output)) => output,
        Ok(Err(error)) => return Err(RemoteError::Failed(format!("ssh failed: {error}"))),
        Err(_) => {
            return Err(RemoteError::Failed(
                "ssh did not answer within 20 seconds. Is the machine reachable?".into(),
            ))
        }
    };

    if !output.status.success() {
        return Err(RemoteError::Failed(failure_message(
            output.status.code(),
            &output.stdout,
            &output.stderr,
        )));
    }
    let mut stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    if stdout.len() > MAX_OUTPUT_BYTES {
        stdout.truncate(MAX_OUTPUT_BYTES);
    }
    Ok(stdout)
}

/// Turn ssh/remote stderr into the one sentence the modal shows.
fn failure_message(status: Option<i32>, stdout: &[u8], stderr: &[u8]) -> String {
    let stderr = String::from_utf8_lossy(stderr);
    let stdout = String::from_utf8_lossy(stdout);
    let detail: String = stderr
        .lines()
        .chain(stdout.lines())
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let detail = detail.trim();
    let code = status
        .map(|code| code.to_string())
        .unwrap_or_else(|| "signal".into());
    if detail.is_empty() {
        return format!("ssh exited with status {code}");
    }
    let mut message = detail.chars().take(MAX_ERROR_CHARS).collect::<String>();
    if detail.chars().count() > MAX_ERROR_CHARS {
        message.push('…');
    }
    // The first connection to a host cannot prompt from a server process.
    if detail
        .to_ascii_lowercase()
        .contains("host key verification failed")
    {
        message
            .push_str(" — accept the host key once on the gateway, for example `ssh <host> true`");
    }
    message
}

/// List the subdirectories of `path` on the machine `command` reaches. An
/// empty `path` lists the remote home directory.
pub async fn list(command: &str, path: &str) -> Result<RemoteListing, RemoteError> {
    let command = parse_command(command)?;
    let cleaned = if path.trim().is_empty() {
        None
    } else {
        Some(clean_remote_path(path)?)
    };
    let stdout = run(&command, &list_script(cleaned.as_deref())).await?;
    parse_listing(&stdout)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ssh(input: &str) -> SshCommand {
        parse_command(input).expect("valid command")
    }

    #[test]
    fn plain_hosts_and_options_parse() {
        assert_eq!(ssh("ssh me@build-box").target(), "me@build-box");
        let ports = ssh("ssh -p 2222 me@build-box");
        assert_eq!(ports.target(), "me@build-box");
        assert!(ports.argv.contains(&"2222".to_string()));
        assert_eq!(ssh("ssh -i /keys/work me@box").target(), "me@box");
        assert_eq!(
            ssh("ssh -o StrictHostKeyChecking=accept-new me@box").target(),
            "me@box"
        );
        assert_eq!(ssh("ssh -J jump@bastion me@box").target(), "me@box");
        assert_eq!(ssh("  ssh   me@box  ").argv, vec!["ssh", "me@box"]);
    }

    #[test]
    fn quoted_arguments_stay_one_word() {
        let command = ssh("ssh -i \"my keys/id ed25519\" me@box");
        assert!(command.argv.contains(&"my keys/id ed25519".to_string()));
        assert_eq!(command.target(), "me@box");
    }

    #[test]
    fn shell_syntax_is_refused_with_an_explanation() {
        for input in [
            "ssh me@box && reboot",
            "ssh me@box; ls",
            "ssh me@box | tee log",
            "ssh $(whoami)@box",
            "ssh me@box ~/repo",
            "ssh me@box *",
        ] {
            let error = parse_command(input).expect_err(input);
            assert!(
                matches!(error, RemoteError::InvalidCommand(_)),
                "{input} parsed: {error:?}"
            );
        }
    }

    #[test]
    fn a_command_must_be_ssh_with_one_destination() {
        assert!(parse_command("").is_err());
        assert!(parse_command("ssh").is_err());
        assert!(parse_command("scp me@box:file .").is_err());
        assert!(parse_command("ssh me@box other@box").is_err());
        assert!(parse_command("ssh 'me@box").is_err());
    }

    #[test]
    fn local_command_options_are_refused() {
        for input in [
            "ssh -o ProxyCommand=touch /tmp/pwned me@box",
            "ssh -oProxyCommand=touch /tmp/pwned me@box",
            "ssh -o LocalCommand=id me@box",
            "ssh -F /tmp/config me@box",
            "ssh -O check me@box",
        ] {
            assert!(
                matches!(parse_command(input), Err(RemoteError::InvalidCommand(_))),
                "{input} was accepted"
            );
        }
    }

    #[test]
    fn shell_quote_survives_a_single_quote() {
        assert_eq!(shell_quote("/srv/it's here"), "'/srv/it'\\''s here'");
        assert_eq!(shell_quote(""), "''");
    }

    #[test]
    fn remote_paths_are_normalized_without_touching_disk() {
        assert_eq!(clean_remote_path("/").unwrap(), "/");
        assert_eq!(
            clean_remote_path("/srv//app/./src").unwrap(),
            "/srv/app/src"
        );
        assert_eq!(clean_remote_path(" /srv/app/ ").unwrap(), "/srv/app");
        assert!(clean_remote_path("srv/app").is_err());
        assert!(clean_remote_path("/srv/../etc").is_err());
        assert!(clean_remote_path("").is_err());
    }

    #[test]
    fn parents_stop_at_the_remote_root() {
        assert_eq!(parent_of("/"), None);
        assert_eq!(parent_of(""), None);
        assert_eq!(parent_of("/srv"), Some("/".into()));
        assert_eq!(parent_of("/srv/app"), Some("/srv".into()));
        assert_eq!(parent_of("/srv/app/"), Some("/srv".into()));
        assert_eq!(join_remote("/", "srv"), "/srv");
        assert_eq!(join_remote("/srv", "app"), "/srv/app");
    }

    #[test]
    fn listing_output_names_directories_only() {
        let stdout = "RIHOME /home/me\nRIPWD /home/me/project\nsrc/\n.github/\nnotes.md\nbuild/\n";
        let listing = parse_listing(stdout).unwrap();
        assert_eq!(listing.home, "/home/me");
        assert_eq!(listing.path, "/home/me/project");
        assert_eq!(listing.parent, Some("/home/me".into()));
        let names: Vec<&str> = listing.entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["build", "src"]);
        assert_eq!(listing.entries[0].path, "/home/me/project/build");
        assert!(listing.entries.iter().all(|e| e.is_dir));
    }

    #[test]
    fn listing_at_the_root_keeps_absolute_child_paths() {
        let listing = parse_listing("RIHOME /root\nRIPWD /\nsrv/\n").unwrap();
        assert_eq!(listing.entries[0].path, "/srv");
        assert_eq!(listing.parent, None);
    }

    #[test]
    fn a_listing_without_its_preamble_is_an_error() {
        assert!(parse_listing("src/\n").is_err());
        assert!(parse_listing("RIHOME /home/me\nsrc/\n").is_err());
    }

    #[test]
    fn listing_scripts_quote_the_path_and_keep_the_login_shell_out() {
        let script = list_script(Some("/srv/it's here"));
        assert!(script.contains("cd '/srv/it'\\''s here'"), "{script}");
        assert!(script.contains("ls -1p"));
        assert!(list_script(None).contains("cd \"$HOME\""));
    }

    /// The script is the whole contract with the remote machine: run it here
    /// with a local `sh` and check that a real directory reads back correctly.
    #[test]
    fn the_listing_script_describes_a_real_directory() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("src")).unwrap();
        std::fs::create_dir(dir.path().join(".hidden")).unwrap();
        std::fs::create_dir(dir.path().join("with space")).unwrap();
        std::fs::write(dir.path().join("README.md"), "x").unwrap();

        let script = list_script(Some(dir.path().to_str().unwrap()));
        let output = std::process::Command::new("sh")
            .args(["-c", &script])
            .output()
            .expect("sh runs the listing script");
        assert!(
            output.status.success(),
            "script failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let listing = parse_listing(&String::from_utf8_lossy(&output.stdout)).unwrap();
        // macOS resolves /var to /private/var, so compare resolved paths rather
        // than the spelling the remote shell printed.
        assert_eq!(
            std::fs::canonicalize(&listing.path).unwrap(),
            dir.path().canonicalize().unwrap(),
            "the listing reports the remote working directory"
        );
        let names: Vec<&str> = listing.entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["src", "with space"]);
        assert!(
            !listing
                .entries
                .iter()
                .any(|entry| entry.name == "README.md"),
            "files are not pickable"
        );
    }

    /// A missing directory is ssh's stderr plus a status, never a panic.
    #[test]
    fn a_missing_directory_fails_the_script() {
        let script = list_script(Some("/definitely/not/here"));
        let output = std::process::Command::new("sh")
            .args(["-c", &script])
            .output()
            .unwrap();
        assert!(!output.status.success());
        assert_eq!(output.status.code(), Some(3));
    }

    #[test]
    fn failure_messages_prefer_stderr_and_hint_at_host_keys() {
        let message = failure_message(Some(255), b"", b"Host key verification failed.");
        assert!(
            message.starts_with("Host key verification failed."),
            "{message}"
        );
        assert!(message.contains("accept the host key"), "{message}");
    }
}
