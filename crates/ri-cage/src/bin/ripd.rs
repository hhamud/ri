//! ripd — the ri-cage daemon CLI.
//!
//! `serve` runs the daemon (root). All other subcommands are control-socket
//! clients that talk to a running daemon, plus `sandbox-run` for one-shot
//! caged execution (provision → spawn → deprovision).

use std::path::PathBuf;

use clap::{Parser, Subcommand};

#[cfg(all(target_os = "linux", feature = "linux-ebpf"))]
use anyhow::{Context as _, Result};
#[cfg(all(target_os = "linux", feature = "linux-ebpf"))]
use ri_cage::protocol::{Request, Response};
#[cfg(all(target_os = "linux", feature = "linux-ebpf"))]
use ri_cage::{client, daemon};

#[derive(Parser)]
#[command(name = "ripd", about = "ri-cage: eBPF session cage daemon")]
struct Opt {
    #[command(subcommand)]
    cmd: Cmd,
    /// Control socket path (override via RI_CAGE_SOCKET).
    #[arg(long, global = true)]
    socket: Option<PathBuf>,
}

#[derive(Subcommand)]
enum Cmd {
    /// Run the daemon (loads eBPF programs, serves the control socket).
    Serve {
        /// Audit log directory (default: ~/.ri/cage/audit).
        #[arg(long)]
        audit_dir: Option<PathBuf>,
        /// Replace pinned program links with freshly attached programs and
        /// take over from any running daemon (used by `ripd reload`).
        #[arg(long)]
        reload_links: bool,
    },
    /// Clean daemon upgrade: spawn a fresh daemon that swaps the pinned
    /// program links (policy state in the pinned maps survives) and takes
    /// over the control socket from the running daemon.
    Reload,
    /// Show provisioned sessions.
    Status,
    /// Provision a session cgroup + policy.
    Provision {
        /// ri session id (the `ri.session.<id>` cgroup).
        #[arg(long)]
        session: String,
        #[arg(long, default_value_t = 1000)]
        uid: u32,
        #[arg(long, default_value_t = 1000)]
        gid: u32,
        /// Policy TOML file (SessionPolicyDoc).
        #[arg(long)]
        policy: PathBuf,
        /// Default command timeout in seconds.
        #[arg(long, default_value_t = 30)]
        timeout: u64,
    },
    /// Update a session's policy (map hot-swap).
    PushPolicy {
        #[arg(long)]
        session: String,
        #[arg(long)]
        policy: PathBuf,
    },
    /// Run a command inside a provisioned session.
    Spawn {
        #[arg(long)]
        session: String,
        /// Timeout in seconds (0 = session default).
        #[arg(long, default_value_t = 0)]
        timeout: u64,
        /// Working directory for the command (default: daemon cwd).
        #[arg(long, value_name = "DIR")]
        cwd: Option<String>,
        /// Command to run via bash -lc.
        #[arg(trailing_var_arg = true, required = true)]
        command: Vec<String>,
    },
    /// Kill all processes in a session cgroup.
    Kill {
        #[arg(long)]
        session: String,
    },
    /// Deprovision a session (kill + remove cgroup + purge map entries).
    Deprovision {
        #[arg(long)]
        session: String,
    },
    /// One-shot: provision a throwaway session, run a command, clean up.
    SandboxRun {
        #[arg(long)]
        policy: PathBuf,
        #[arg(long, default_value_t = 1000)]
        uid: u32,
        #[arg(long, default_value_t = 1000)]
        gid: u32,
        #[arg(long, default_value_t = 60)]
        timeout: u64,
        /// Working directory for the command (default: daemon cwd).
        #[arg(long, value_name = "DIR")]
        cwd: Option<String>,
        #[arg(trailing_var_arg = true, required = true)]
        command: Vec<String>,
    },
}

#[cfg(all(target_os = "linux", feature = "linux-ebpf"))]
fn socket(opt: &Opt) -> PathBuf {
    opt.socket
        .clone()
        .unwrap_or_else(daemon::default_socket_path)
}

#[cfg(all(target_os = "linux", feature = "linux-ebpf"))]
/// In reload mode: SIGTERM the running daemon (identified via SO_PEERCRED
/// on a probe connection) and wait for it to release the socket path.
/// Called BEFORE `Daemon::init_with`, which swaps the pinned links while
/// the old daemon's attachments are still live — enforcement is continuous.
fn take_over_from_running_daemon(sock: &PathBuf) {
    let Some(pid) = ri_cage::takeover::probe_listener_pid(sock) else {
        tracing::info!("no running daemon to take over from");
        return;
    };
    tracing::info!(pid, "SIGTERM to running daemon (reload takeover)");
    ri_cage::takeover::terminate_and_wait(pid, sock, std::time::Duration::from_secs(5));
}

#[cfg(all(target_os = "linux", feature = "linux-ebpf"))]
fn print_response(resp: Response) -> Result<()> {
    match resp {
        Response::Spawn {
            exit_code,
            stdout,
            stderr,
            killed,
        } => {
            print!("{stdout}");
            eprint!("{stderr}");
            if killed {
                eprintln!("\n[ri-cage] killed on timeout");
            }
            if let Some(code) = exit_code {
                if code != 0 {
                    std::process::exit(code);
                }
            }
        }
        other => println!("{}", serde_json::to_string_pretty(&other)?),
    }
    Ok(())
}

#[cfg(not(all(target_os = "linux", feature = "linux-ebpf")))]
fn main() {
    eprintln!("{}", ri_cage::daemon::unavailable());
    std::process::exit(1);
}

#[cfg(all(target_os = "linux", feature = "linux-ebpf"))]
#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();
    let opt = Opt::parse();

    match &opt.cmd {
        Cmd::Serve {
            audit_dir,
            reload_links,
        } => {
            daemon::ensure_root()?;
            let audit_dir = audit_dir.clone().unwrap_or_else(daemon::default_audit_dir);
            let mode = if *reload_links {
                daemon::loader::LinkMode::Replace
            } else {
                daemon::loader::LinkMode::Reopen
            };
            let sock = socket(&opt);
            if *reload_links {
                take_over_from_running_daemon(&sock);
            }
            let daemon = daemon::Daemon::init_with(audit_dir, mode)?;
            daemon::control::serve(&sock, daemon).await?;
        }
        Cmd::Reload => {
            // Orchestrate the swap: spawn a detached `serve --reload-links`
            // and exit. The child replaces the pinned links first, then
            // SIGTERMs the old daemon and takes over the socket — policy
            // state in the pinned maps survives, enforcement never lapses.
            let sock = socket(&opt);
            let current = std::env::current_exe().context("locate ripd binary")?;
            let audit_dir = daemon::default_audit_dir();
            // Detach fully: new session (setsid), stdin from /dev/null,
            // logs to a file — the daemon must not hold the CLI's (or the
            // ssh session's) stdout/stderr open after the CLI exits.
            let log = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open("/tmp/ripd-reload.log")
                .context("open reload log")?;
            let log2 = log.try_clone().context("clone reload log")?;
            use std::os::unix::process::CommandExt;
            use std::process::Stdio;
            let child = unsafe {
                std::process::Command::new(&current)
                    .arg("--socket")
                    .arg(&sock)
                    .arg("serve")
                    .arg("--audit-dir")
                    .arg(&audit_dir)
                    .arg("--reload-links")
                    .stdin(Stdio::null())
                    .stdout(Stdio::from(log))
                    .stderr(Stdio::from(log2))
                    .pre_exec(|| {
                        libc::setsid();
                        Ok(())
                    })
                    .spawn()
                    .context("spawn replacement daemon")?
            };
            // std::process::Child does not kill on drop: the daemon keeps
            // running (reparented to init) after the CLI exits.
            println!(
                "replacement daemon spawned (pid {}); log: /tmp/ripd-reload.log",
                child.id()
            );
        }
        Cmd::Status => print_response(client::request(&socket(&opt), &Request::Status)?)?,
        Cmd::Provision {
            session,
            uid,
            gid,
            policy,
            timeout,
        } => {
            let toml = std::fs::read_to_string(policy).context("read policy file")?;
            print_response(client::request(
                &socket(&opt),
                &Request::Provision {
                    session_id: session.clone(),
                    uid: *uid,
                    gid: *gid,
                    policy_toml: toml,
                    timeout_secs: *timeout,
                },
            )?)?
        }
        Cmd::PushPolicy { session, policy } => {
            let toml = std::fs::read_to_string(policy).context("read policy file")?;
            print_response(client::request(
                &socket(&opt),
                &Request::PushPolicy {
                    session_id: session.clone(),
                    policy_toml: toml,
                },
            )?)?
        }
        Cmd::Spawn {
            session,
            timeout,
            command,
            cwd,
        } => print_response(client::request(
            &socket(&opt),
            &Request::Spawn {
                session_id: session.clone(),
                command: command.join(" "),
                timeout_secs: *timeout,
                cwd: cwd.clone(),
                tool: None,
            },
        )?)?,
        Cmd::Kill { session } => print_response(client::request(
            &socket(&opt),
            &Request::Kill {
                session_id: session.clone(),
            },
        )?)?,
        Cmd::Deprovision { session } => print_response(client::request(
            &socket(&opt),
            &Request::DeProvision {
                session_id: session.clone(),
            },
        )?)?,
        Cmd::SandboxRun {
            policy,
            uid,
            gid,
            timeout,
            command,
            cwd,
        } => {
            let session_id = format!("oneshot-{}", uuid::Uuid::new_v4());
            let toml = std::fs::read_to_string(policy).context("read policy file")?;
            let sock = socket(&opt);
            print_response(client::request(
                &sock,
                &Request::Provision {
                    session_id: session_id.clone(),
                    uid: *uid,
                    gid: *gid,
                    policy_toml: toml,
                    timeout_secs: *timeout,
                },
            )?)?;
            let run = client::request(
                &sock,
                &Request::Spawn {
                    session_id: session_id.clone(),
                    command: command.join(" "),
                    timeout_secs: *timeout,
                    cwd: cwd.clone(),
                    tool: None,
                },
            );
            let _ = client::request(&sock, &Request::DeProvision { session_id });
            print_response(run?)?;
        }
    }
    Ok(())
}
