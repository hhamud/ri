// coments:allow: the skip list and the symlink stance need their rationale written down.
//! Directory walk that finds Rust sources, skipping build output and scratch.
//!
//! Deliberately std-only and symlink-shy: the workspace has a `target/` with
//! hardlinked caches and a vendor tree of generated sources, and a walk that
//! followed symlinks would loop or count dependencies as our code.

use std::path::{Path, PathBuf};

/// Directories that never hold first-party Rust sources.
const SKIP_DIRS: [&str; 9] = [
    "target",
    ".git",
    ".scratch",
    "node_modules",
    ".local",
    "dist",
    ".ri",
    ".lake",
    ".venv",
];

/// Every `.rs` file under `roots`, sorted for reproducible output.
///
/// A `root` that is itself a file is returned as-is, so `just coments
/// crates/ri-sdk/src/lib.rs` works. Empty `roots` means the current directory.
pub fn rust_files(roots: &[PathBuf]) -> Vec<PathBuf> {
    let roots: Vec<PathBuf> = if roots.is_empty() {
        vec![PathBuf::from(".")]
    } else {
        roots.to_vec()
    };

    let mut found = Vec::new();
    for root in roots {
        if root.is_file() {
            if is_rust(&root) {
                found.push(root);
            }
            continue;
        }
        walk(&root, &mut found);
    }
    found.sort();
    found.dedup();
    found
}

fn walk(dir: &Path, found: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut paths: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
    paths.sort();

    for path in paths {
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            let name = path
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("");
            if SKIP_DIRS.contains(&name) {
                continue;
            }
            walk(&path, found);
        } else if meta.is_file() && is_rust(&path) {
            found.push(path);
        }
    }
}

fn is_rust(path: &Path) -> bool {
    matches!(path.extension().and_then(|ext| ext.to_str()), Some("rs"))
        && !path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.ends_with(".rs.bk"))
}
