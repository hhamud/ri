//! Builds the ri-cage-ebpf crate for the bpf target and exposes the
//! artifact in OUT_DIR (Linux only — eBPF enforcement is gateway-only).

fn main() -> anyhow::Result<()> {
    println!("cargo:rerun-if-env-changed=CARGO_CFG_TARGET_OS");
    #[cfg(feature = "linux-ebpf")]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("linux") {
        build_ebpf()?;
    }
    Ok(())
}

#[cfg(feature = "linux-ebpf")]
fn build_ebpf() -> anyhow::Result<()> {
    use anyhow::Context as _;
    use std::io::{BufRead, BufReader};
    use std::process::{Command, Stdio};

    // ri-cage-ebpf is excluded from the workspace (it builds for the bpf
    // target). Current cargo rejects `--features` for a package outside the
    // workspace, so this invokes nightly cargo directly and does not pass
    // `--features`. The eBPF bin is not feature-gated.
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../ri-cage-ebpf");
    println!("cargo:rerun-if-changed={}", root.display());
    println!("cargo:rerun-if-env-changed=AYA_BUILD_SKIP");
    if std::env::var_os("AYA_BUILD_SKIP").is_some() {
        return Ok(());
    }

    let out_dir = std::path::PathBuf::from(std::env::var("OUT_DIR").context("OUT_DIR")?);
    let target_dir = out_dir
        .join("aya-build")
        .join("target")
        .join("ri-cage-ebpf");
    let manifest = root.join("Cargo.toml");

    let mut cmd = Command::new("rustup");
    cmd.args(["run", "nightly", "cargo", "build", "--manifest-path"])
        .arg(&manifest)
        .args([
            "--bins",
            "--message-format=json",
            "--release",
            "--target",
            "bpfel-unknown-none",
            "-Z",
            "build-std=core",
            "--target-dir",
        ])
        .arg(&target_dir);
    cmd.env(
        "CARGO_ENCODED_RUSTFLAGS",
        "--cfg=bpf_target_arch=\"x86_64\"\u{1f}-Cdebuginfo=2\u{1f}-Clink-arg=--btf",
    );
    cmd.env_remove("RUSTC");
    cmd.env_remove("RUSTC_WORKSPACE_WRAPPER");
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());

    let mut child = cmd
        .spawn()
        .with_context(|| format!("failed to spawn {cmd:?}"))?;
    let stderr = child.stderr.take().context("stderr")?;
    let stderr_thread = std::thread::spawn(move || {
        let reader = BufReader::new(stderr);
        for line in reader.lines() {
            let line = line.unwrap_or_default();
            println!("cargo:warning={line}");
        }
    });
    let stdout = child.stdout.take().context("stdout")?;
    let mut executables = Vec::new();
    for line in BufReader::new(stdout).lines() {
        let line = line.context("read cargo stdout")?;
        if let Some(path) = artifact_executable(&line) {
            executables.push(path);
        }
    }
    let status = child.wait().context("wait for eBPF cargo")?;
    stderr_thread.join().ok();
    if !status.success() {
        return Err(anyhow::anyhow!("eBPF cargo failed: {status}"));
    }
    if executables.is_empty() {
        return Err(anyhow::anyhow!("eBPF cargo produced no executable"));
    }
    for binary in executables {
        let name = std::path::Path::new(&binary)
            .file_name()
            .context("eBPF executable name")?;
        let dst = out_dir.join(name);
        std::fs::copy(&binary, &dst)
            .with_context(|| format!("copy {} to {}", binary, dst.display()))?;
    }
    Ok(())
}

#[cfg(feature = "linux-ebpf")]
fn artifact_executable(line: &str) -> Option<String> {
    #[derive(serde::Deserialize)]
    struct BuildArtifact {
        reason: String,
        #[serde(default)]
        executable: Option<String>,
    }
    let value: BuildArtifact = serde_json::from_str(line).ok()?;
    if value.reason != "compiler-artifact" {
        return None;
    }
    value.executable
}
