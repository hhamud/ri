use anyhow::{bail, Result};
use ri_cage::macos::Runner;
use ri_cage::policy::schema::{FsMode, FsRule, NetMode, SessionPolicyDoc};
use ri_cage::protocol::Response;
use std::{
    path::{Path, PathBuf},
    sync::OnceLock,
    time::Duration,
};
use tokio::task::JoinHandle;

struct Probe {
    _root: tempfile::TempDir,
    binary: PathBuf,
}
fn probe() -> &'static Path {
    static PROBE: OnceLock<Probe> = OnceLock::new();
    &PROBE
        .get_or_init(|| {
            let root = tempfile::tempdir().unwrap();
            let binary = root.path().join("probe");
            let output = std::process::Command::new("/usr/bin/xcrun")
                .args(["clang", "-O0", "-Wall", "-Wextra"])
                .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/support/native_probe.c"))
                .arg("-o")
                .arg(&binary)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "probe setup failed: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            Probe {
                _root: root,
                binary,
            }
        })
        .binary
}

pub fn quoted(value: impl AsRef<Path>) -> String {
    format!(
        "'{}'",
        value.as_ref().to_str().unwrap().replace('\'', "'\"'\"'")
    )
}
pub struct Fixture {
    pub _root: tempfile::TempDir,
    pub workspace: PathBuf,
    pub scratch: PathBuf,
    pub outside: PathBuf,
    pub policy: SessionPolicyDoc,
    pub runner: Runner,
}
impl Fixture {
    pub fn new() -> Self {
        assert!(
            ri_cage::macos::available(),
            "ENVIRONMENT_BLOCKED: kernel Seatbelt activation unavailable"
        );
        let root =
            tempfile::tempdir_in(std::fs::canonicalize(std::env::temp_dir()).unwrap()).unwrap();
        let workspace = root.path().join("workspace");
        let scratch = root.path().join("scratch");
        let outside = root.path().join("outside");
        for p in [&workspace, &scratch, &outside, &scratch.join("tmp")] {
            std::fs::create_dir_all(p).unwrap();
        }
        std::fs::copy(probe(), workspace.join("probe")).unwrap();
        let mut policy = SessionPolicyDoc::default();
        policy.net.mode = NetMode::DenyAll;
        for p in [&workspace, &scratch] {
            policy.fs.push(FsRule {
                path: p.to_str().unwrap().into(),
                mode: FsMode::all(),
            });
        }
        for p in ["/bin", "/usr/bin", "/usr/lib", "/System/Library"] {
            policy.fs.push(FsRule {
                path: p.into(),
                mode: FsMode {
                    read: true,
                    write: false,
                    exec: true,
                },
            });
        }
        policy.fs.push(FsRule {
            path: "/dev/null".into(),
            mode: FsMode {
                read: true,
                write: true,
                exec: false,
            },
        });
        Self {
            _root: root,
            workspace,
            scratch,
            outside,
            policy,
            runner: Runner::default(),
        }
    }
    pub async fn run(
        &self,
        session: &str,
        policy: &SessionPolicyDoc,
        command: &str,
    ) -> Result<Output> {
        Output::from(
            self.runner
                .run(session, policy, &self.workspace, &self.scratch, command, 6)
                .await?,
        )
    }
    pub fn start(
        &self,
        session: &str,
        policy: &SessionPolicyDoc,
        command: String,
        timeout: u64,
    ) -> Job {
        let runner = self.runner.clone();
        let policy = policy.clone();
        let ws = self.workspace.clone();
        let scratch = self.scratch.clone();
        let session = session.to_owned();
        Job(Some(tokio::spawn(async move {
            Output::from(
                runner
                    .run(&session, &policy, &ws, &scratch, &command, timeout)
                    .await?,
            )
        })))
    }
    pub fn admitted(&self, policy: &SessionPolicyDoc, requirement: &str) {
        let result = ri_cage::macos::compile_profile(policy);
        assert!(
            result.is_ok(),
            "{requirement}: POLICY_ADMISSION_GAP: {:?}; operation assertions have not executed",
            result.err()
        );
    }
    pub fn loopback(&self) -> SessionPolicyDoc {
        let mut p = self.policy.clone();
        p.flags.bind_loopback = true;
        p.flags.connect_loopback = true;
        p
    }
    pub fn path(&self, name: &str) -> PathBuf {
        self.workspace.join(name)
    }
}
#[derive(Debug)]
pub struct Output {
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub killed: bool,
}
impl Output {
    pub fn from(response: Response) -> Result<Self> {
        match response {
            Response::Spawn {
                exit_code,
                stdout,
                stderr,
                killed,
            } => Ok(Self {
                code: exit_code,
                stdout,
                stderr,
                killed,
            }),
            other => bail!("unexpected response: {other:?}"),
        }
    }
    pub fn success(&self) {
        assert!(
            !self.killed && self.code == Some(0),
            "native operation failed: {self:?}; stderr={}",
            self.stderr
        );
    }
    pub fn number(&self, key: &str) -> i64 {
        self.success();
        metric(&self.stdout, key)
    }

    pub fn allowed(&self) {
        assert_eq!(self.number("rc"), 0, "operation was not allowed: {self:?}");
    }
    pub fn denied(&self) {
        assert_eq!(self.number("rc"), -1, "operation escaped policy: {self:?}");
        assert!(
            [libc::EPERM as i64, libc::EACCES as i64].contains(&self.number("errno")),
            "failure was not a policy denial: {self:?}"
        );
    }
}
pub fn metric(text: &str, key: &str) -> i64 {
    text.split_whitespace()
        .find_map(|part| {
            part.strip_prefix(&format!("{key}="))
                .and_then(|value| value.parse().ok())
        })
        .unwrap_or_else(|| panic!("missing {key} native telemetry: {text:?}"))
}

pub struct Job(Option<JoinHandle<Result<Output>>>);
impl Job {
    pub async fn wait(mut self) -> Output {
        let handle = self.0.take().unwrap();
        // The production timeout is <=6s in every caller (except explicit 1s
        // cleanup tests). Abort on a hung adapter as well as test failure.
        let mut guard = Job(Some(handle));
        let output = tokio::time::timeout(Duration::from_secs(9), guard.0.as_mut().unwrap())
            .await
            .expect("native runner exceeded contract deadline")
            .expect("native runner task panicked")
            .expect("native runner rejected contract command");
        guard.0.take();
        output
    }
}
impl Drop for Job {
    fn drop(&mut self) {
        if let Some(job) = self.0.take() {
            job.abort();
        }
    }
}
pub async fn file(path: &Path) -> String {
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if let Ok(text) = std::fs::read_to_string(path) {
                if !text.is_empty() {
                    return text;
                }
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|_| {
        panic!(
            "PRECONDITION_NOT_REACHED: {} was not written",
            path.display()
        )
    })
}
pub fn release(path: &Path) {
    std::fs::write(path, "go").unwrap();
}
pub fn port(text: &str) -> u16 {
    let n = text.trim().parse().unwrap();
    assert_ne!(n, 0);
    n
}

// Hooks are a tests-only unimplemented interface, allowed by the spec-first
// workflow. No fake service, audit record or policy enforcement is provided.
// Wire these to the real native control plane when it exists. Baseline tests
// using them report HARNESS_GAP, never a successful behavioral check.
#[derive(Clone, Copy, Debug)]
pub enum Fault {
    Stop,
    LoseEvents,
    RejectNextUpdate,
    Restart,
}
#[derive(Debug)]
pub struct Audit {
    pub session: String,
    pub tool: String,
    pub pid: u32,
    pub operation: String,
    pub denied: bool,
}
pub struct Control;
impl Control {
    pub async fn connect(_: &Fixture) -> Result<Self> {
        bail!(
            "HARNESS_GAP: native session control, audit and enforcement fault API not implemented"
        )
    }
    pub async fn push(&self, _: &str, _: &SessionPolicyDoc) -> Result<()> {
        bail!("HARNESS_GAP: native live policy update")
    }
    pub async fn fault(&self, _: Fault) -> Result<()> {
        bail!("HARNESS_GAP: native enforcement fault injection")
    }
    pub async fn audit(&self) -> Result<Vec<Audit>> {
        bail!("HARNESS_GAP: native structured audit stream")
    }
    pub async fn healthy(&self) -> Result<()> {
        bail!("HARNESS_GAP: native enforcement health barrier")
    }
    pub async fn run(&self, _: &Fixture, _: &str, _: &str, _: &str) -> Result<Output> {
        bail!("HARNESS_GAP: tool-attributed native spawn")
    }
}

pub struct Detached {
    pid: i32,
    executable: PathBuf,
}
impl Detached {
    pub fn new(pid: i32, executable: PathBuf) -> Self {
        assert!(pid > 1);
        Self { pid, executable }
    }
    pub fn alive(&self) -> bool {
        // Only inspect/signal our exact disposable helper, never a reused PID.
        unsafe extern "C" {
            fn proc_pidpath(pid: i32, buffer: *mut libc::c_void, size: u32) -> i32;
        }
        let mut buf = [0u8; 4096];
        let n = unsafe { proc_pidpath(self.pid, buf.as_mut_ptr().cast(), buf.len() as u32) };
        if n <= 0 {
            return false;
        }
        let len = buf.iter().position(|b| *b == 0).unwrap_or(buf.len());
        Path::new(std::str::from_utf8(&buf[..len]).unwrap()) == self.executable
    }
}
impl Drop for Detached {
    fn drop(&mut self) {
        if self.alive() {
            unsafe {
                libc::kill(self.pid, libc::SIGKILL);
            }
        }
    }
}
