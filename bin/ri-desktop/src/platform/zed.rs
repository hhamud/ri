use std::path::Path;
use std::process::Command;
use std::sync::OnceLock;

#[derive(Debug, Clone)]
pub struct OpenZedResult {
    pub ok: bool,
    pub error: Option<String>,
}

pub fn canonicalize_workspace_root(root: &str) -> anyhow::Result<String> {
    let trimmed = root.trim();
    if trimmed.is_empty() {
        anyhow::bail!("workspace root must be a non-empty path");
    }
    let canonical = std::fs::canonicalize(trimmed)?;
    if !canonical.is_dir() {
        anyhow::bail!("workspace root is not a directory");
    }
    Ok(canonical.to_string_lossy().into_owned())
}

pub fn can_open_in_zed(root: &str) -> bool {
    zed_available() && canonicalize_workspace_root(root).is_ok()
}

fn zed_available() -> bool {
    static AVAILABLE: OnceLock<bool> = OnceLock::new();
    *AVAILABLE.get_or_init(|| which::which("zed").is_ok() || zed_app_exists())
}

fn zed_app_exists() -> bool {
    Path::new("/Applications/Zed.app").exists()
}

pub fn open_workspace_in_zed(root: &str) -> OpenZedResult {
    let canonical = match canonicalize_workspace_root(root) {
        Ok(p) => p,
        Err(e) => {
            return OpenZedResult {
                ok: false,
                error: Some(e.to_string()),
            };
        }
    };
    if which::which("zed").is_ok() {
        return spawn("zed", &["-e", &canonical]);
    }
    if cfg!(target_os = "macos") {
        return spawn("open", &["-a", "Zed", &canonical]);
    }
    OpenZedResult {
        ok: false,
        error: Some("Zed CLI was not found".into()),
    }
}

fn spawn(cmd: &str, args: &[&str]) -> OpenZedResult {
    match Command::new(cmd).args(args).spawn() {
        Ok(_) => OpenZedResult {
            ok: true,
            error: None,
        },
        Err(e) => OpenZedResult {
            ok: false,
            error: Some(if e.kind() == std::io::ErrorKind::NotFound {
                "Zed CLI was not found".into()
            } else {
                e.to_string()
            }),
        },
    }
}
