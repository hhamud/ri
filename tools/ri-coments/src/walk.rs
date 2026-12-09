use std::path::{Path, PathBuf};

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
