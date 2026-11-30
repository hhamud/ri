//! End-to-end contract for adding a workspace over SSH.
//!
//! The shipped `ri-server` binary is booted against an empty database, and a
//! fake `ssh` on its PATH stands in for another machine: it runs the remote
//! script locally, so the server's argument construction, the listing script
//! and the parsing are all exercised through a real WebSocket. What is *not*
//! simulated is ssh itself — the command is parsed and invoked exactly as it
//! would be for a real host.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use ri_sdk::client::{rpc::Config as RpcConfig, AppChannel};
use ri_sdk::config::ServerConfig;
use ri_sdk::protocol::workspace::{ServerDirectoryEntry, WorkspaceActionPayload, WorkspaceData};
use ri_sdk::protocol::{ClientMessage, ServerMessage};
use ri_server::server::db::config::ConfigRepository;
use ri_server::server::db::Database;

const TOKEN: &str = "ssh-workspace-e2e";

fn require_loopback(test: &str) -> bool {
    match std::net::TcpListener::bind("127.0.0.1:0") {
        Ok(listener) => {
            drop(listener);
            true
        }
        Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => {
            eprintln!("skipping {test}: loopback unavailable: {error}");
            false
        }
        Err(error) => panic!("could not verify loopback: {error}"),
    }
}

/// A stand-in for `ssh` that behaves like a machine whose home and filesystem
/// are this one: the last argument is the remote command, run with `sh`.
fn fake_ssh(dir: &Path) -> PathBuf {
    let path = dir.join("ssh");
    let mut file = std::fs::File::create(&path).unwrap();
    file.write_all(
        b"#!/bin/sh\n\
          # Stand-in for ssh in the SSH workspace e2e test: the remote command\n\
          # is the last argument, and this machine plays the remote host.\n\
          for last; do :; done\n\
          exec sh -c \"$last\"\n",
    )
    .unwrap();
    file.flush().unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    path
}

struct RiServer {
    child: Child,
    port: u16,
    log_path: PathBuf,
}

impl RiServer {
    async fn start(tmp: &Path, ssh_dir: &Path) -> Self {
        let db_path = tmp.join("ri-e2e.db");
        let port = {
            let probe = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            probe.local_addr().unwrap().port()
        };
        {
            let db = Database::open(&db_path).await.expect("open e2e database");
            db.save_config(&ServerConfig {
                bind_addr: format!("127.0.0.1:{port}"),
                auth_token: Some(TOKEN.to_string()),
                ..Default::default()
            })
            .await
            .expect("seed server config");
        }
        let inherited = std::env::var("PATH").unwrap_or_default();
        let log_path = tmp.join("ri-server.log");
        let log = std::fs::File::create(&log_path).unwrap();
        let child = Command::new(env!("CARGO_BIN_EXE_ri-server"))
            .arg("--config")
            .arg(&db_path)
            .env("RUST_LOG", "info")
            .env("PATH", format!("{}:{inherited}", ssh_dir.display()))
            .stdout(Stdio::null())
            .stderr(Stdio::from(log))
            .spawn()
            .expect("spawn ri-server");
        let server = Self {
            child,
            port,
            log_path,
        };
        server.wait_until_listening().await;
        server
    }

    fn url(&self) -> String {
        format!("ws://127.0.0.1:{}/v2/rpc?token={TOKEN}", self.port)
    }

    async fn wait_until_listening(&self) {
        let deadline = Instant::now() + Duration::from_secs(30);
        while Instant::now() < deadline {
            if std::net::TcpStream::connect(("127.0.0.1", self.port)).is_ok() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!(
            "ri-server never listened on port {} within 30s:\n{}",
            self.port,
            self.log_tail()
        );
    }

    fn log_tail(&self) -> String {
        let text = std::fs::read_to_string(&self.log_path).unwrap_or_default();
        let lines: Vec<&str> = text.lines().collect();
        lines[lines.len().saturating_sub(20)..].join("\n")
    }
}

impl Drop for RiServer {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn summarise(message: &ServerMessage) -> String {
    format!("{message:?}").chars().take(160).collect()
}

fn drain(client: &mut AppChannel) {
    while client.try_recv().is_ok() {}
}

async fn await_matching(
    client: &mut AppChannel,
    what: &str,
    mut matches: impl FnMut(&ServerMessage) -> bool,
) -> ServerMessage {
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut seen: Vec<String> = Vec::new();
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let next = tokio::time::timeout(left, client.recv())
            .await
            .unwrap_or_else(|_| panic!("timed out waiting for {what}; saw {seen:?}"));
        let Some(message) = next else {
            panic!("server closed the connection while waiting for {what}; saw {seen:?}");
        };
        if matches(&message) {
            return message;
        }
        seen.push(summarise(&message));
    }
}

async fn send(client: &mut AppChannel, action: WorkspaceActionPayload) {
    drain(client);
    client
        .send(ClientMessage::WorkspaceAction { action })
        .await
        .unwrap();
}

async fn connect(
    client: &mut AppChannel,
    command: &str,
) -> (String, String, Vec<ServerDirectoryEntry>) {
    send(
        client,
        WorkspaceActionPayload::ConnectSsh {
            command: command.to_string(),
        },
    )
    .await;
    match await_matching(client, "ssh connection", |message| {
        matches!(
            message,
            ServerMessage::SshConnected { .. } | ServerMessage::SshOperationFailed { .. }
        )
    })
    .await
    {
        ServerMessage::SshConnected {
            home,
            path,
            entries,
            ..
        } => {
            assert_eq!(home, path, "the picker opens on the home directory");
            (home, path, entries)
        }
        other => panic!("connect failed: {}", summarise(&other)),
    }
}

async fn list(
    client: &mut AppChannel,
    command: &str,
    path: &str,
) -> (String, Option<String>, Vec<ServerDirectoryEntry>) {
    send(
        client,
        WorkspaceActionPayload::ListRemoteDirectories {
            command: command.to_string(),
            path: path.to_string(),
        },
    )
    .await;
    match await_matching(client, "remote listing", |message| {
        matches!(
            message,
            ServerMessage::RemoteDirectories { .. } | ServerMessage::SshOperationFailed { .. }
        )
    })
    .await
    {
        ServerMessage::RemoteDirectories {
            path,
            parent,
            entries,
            ..
        } => (path, parent, entries),
        other => panic!("listing failed: {}", summarise(&other)),
    }
}

async fn register(client: &mut AppChannel, command: &str, path: &Path) -> WorkspaceData {
    send(
        client,
        WorkspaceActionPayload::RegisterSshWorkspace {
            command: command.to_string(),
            path: path.to_string_lossy().into_owned(),
            name: None,
        },
    )
    .await;
    match await_matching(client, "workspace snapshot", |message| {
        matches!(
            message,
            ServerMessage::WorkspaceSnapshot { .. } | ServerMessage::SshOperationFailed { .. }
        )
    })
    .await
    {
        ServerMessage::WorkspaceSnapshot { workspace } => workspace,
        other => panic!("register failed: {}", summarise(&other)),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ssh_workspace_is_picked_and_registered_end_to_end() {
    if !require_loopback("ssh_workspace_is_picked_and_registered_end_to_end") {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let ssh_dir = tmp.path().join("bin");
    std::fs::create_dir_all(&ssh_dir).unwrap();
    fake_ssh(&ssh_dir);

    // The "remote" project, with one hidden and one plain sibling.
    let remote_root = tmp.path().join("remote");
    let project = remote_root.join("project a");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::create_dir_all(remote_root.join("other")).unwrap();
    std::fs::create_dir_all(remote_root.join(".hidden")).unwrap();
    std::fs::write(remote_root.join("notes.md"), "not a folder\n").unwrap();
    let project = project.canonicalize().unwrap();

    let server = RiServer::start(tmp.path(), &ssh_dir).await;
    let mut client = AppChannel::connect(RpcConfig::new(server.url()))
        .await
        .expect("connect to ri-server");

    // Step one: the command reaches a machine and its home directory opens.
    let (home, _, _) = connect(&mut client, "ssh me@build-box").await;
    assert_eq!(
        home,
        std::env::var("HOME").unwrap(),
        "the fake host reports this machine's home"
    );

    // Step one is refused for anything that is not an ssh command.
    send(
        &mut client,
        WorkspaceActionPayload::ConnectSsh {
            command: "ssh me@build-box && rm -rf /".to_string(),
        },
    )
    .await;
    let refused = await_matching(&mut client, "refused command", |message| {
        matches!(message, ServerMessage::SshOperationFailed { .. })
    })
    .await;
    match refused {
        ServerMessage::SshOperationFailed { message, .. } => {
            assert!(message.contains("shell"), "explains the refusal: {message}")
        }
        other => unreachable!("{}", summarise(&other)),
    }

    // Step two: browse the machine, then register the folder that was picked.
    let (listed, parent, entries) = list(
        &mut client,
        "ssh me@build-box",
        &remote_root.to_string_lossy(),
    )
    .await;
    // macOS resolves /var to /private/var: compare resolved paths, not spellings.
    assert_eq!(
        std::fs::canonicalize(&listed).unwrap(),
        remote_root.canonicalize().unwrap(),
        "the listing reports the canonical remote path"
    );
    assert_eq!(
        std::fs::canonicalize(parent.expect("the listing reports a parent")).unwrap(),
        tmp.path().canonicalize().unwrap()
    );
    let names: Vec<&str> = entries.iter().map(|entry| entry.name.as_str()).collect();
    assert_eq!(
        names,
        vec!["other", "project a"],
        "dot folders and files are skipped"
    );
    let picked = entries
        .iter()
        .find(|entry| entry.name == "project a")
        .expect("the project is listed")
        .path
        .clone();
    assert_eq!(std::fs::canonicalize(&picked).unwrap(), project);

    let workspace = register(&mut client, "ssh me@build-box", Path::new(&picked)).await;
    assert_eq!(workspace.root_dir, picked);
    assert_eq!(workspace.ssh_command, "ssh me@build-box");
    assert_eq!(workspace.name, "project a");
    assert_eq!(workspace.description, "ssh:me@build-box");

    // Registering the same folder twice is idempotent.
    let again = register(&mut client, "ssh me@build-box", Path::new(&picked)).await;
    assert_eq!(again.id, workspace.id);

    // The same path on another machine is a different workspace.
    let elsewhere = register(&mut client, "ssh me@other-box", Path::new(&picked)).await;
    assert_ne!(elsewhere.id, workspace.id);

    // Sessions in an SSH workspace are refused, with a message that says why:
    // no tool path reaches the remote machine yet.
    drain(&mut client);
    client
        .send(ClientMessage::NewSessionInWorkspace {
            workspace_id: workspace.id.clone(),
        })
        .await
        .unwrap();
    match await_matching(&mut client, "session refusal", |message| {
        matches!(
            message,
            ServerMessage::SessionInWorkspaceCreationFailed { .. }
                | ServerMessage::Authenticated { .. }
        )
    })
    .await
    {
        ServerMessage::SessionInWorkspaceCreationFailed { message, .. } => assert!(
            message.contains("over SSH"),
            "the refusal names the transport: {message}"
        ),
        other => panic!(
            "a session must not start in an SSH workspace: {}",
            summarise(&other)
        ),
    }
}
