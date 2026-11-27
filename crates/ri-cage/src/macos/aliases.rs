//! Seatbelt filters paths, so writable trees need a preflight inode-alias check.
//! This is conservative and bounded; it is not an atomic filesystem snapshot.
use crate::policy::schema::SessionPolicyDoc;
use anyhow::{Context, Result};
use std::{
    collections::{HashMap, HashSet},
    os::unix::fs::MetadataExt,
    path::PathBuf,
};

const MAX_ENTRIES: usize = 200_000;

pub(super) fn validate(policy: &SessionPolicyDoc) -> Result<()> {
    let rules = super::profile::resolve_rules(policy)?;
    let mut roots: Vec<PathBuf> = Vec::new();
    for (path, mode) in &rules {
        if mode.write && !roots.iter().any(|root| path.starts_with(root)) {
            roots.retain(|root| !root.starts_with(path));
            roots.push(path.clone());
        }
    }
    let mut pending = roots;
    let mut visited_directories = HashSet::new();
    let mut files: HashMap<(u64, u64), (u64, u64, PathBuf)> = HashMap::new();
    let mut entries = 0;
    while let Some(path) = pending.pop() {
        entries += 1;
        anyhow::ensure!(
            entries <= MAX_ENTRIES,
            "macOS alias check exceeds 200,000 entries; use a narrower workspace"
        );
        let denied = rules
            .iter()
            .any(|(root, mode)| mode.is_none() && path.starts_with(root));
        if denied {
            continue;
        }
        let writable = rules
            .iter()
            .filter(|(root, _)| path.starts_with(root))
            .max_by_key(|(root, _)| root.components().count())
            .is_some_and(|(_, mode)| mode.write);
        // Traverse a read-only ancestor only to reach a writable exception.
        // Its files must not count as safe aliases of writable files.
        if !writable
            && !rules
                .iter()
                .any(|(root, mode)| mode.write && root.starts_with(&path))
        {
            continue;
        }
        let metadata = std::fs::symlink_metadata(&path)
            .with_context(|| format!("inspect sandbox path {}", path.display()))?;
        if metadata.is_dir() {
            if !visited_directories.insert((metadata.dev(), metadata.ino())) {
                continue;
            }
            for entry in std::fs::read_dir(&path)
                .with_context(|| format!("inspect sandbox directory {}", path.display()))?
            {
                anyhow::ensure!(
                    entries + pending.len() < MAX_ENTRIES,
                    "macOS alias check exceeds 200,000 entries; use a narrower workspace"
                );
                pending.push(entry?.path());
            }
        } else if writable && metadata.is_file() && metadata.nlink() > 1 {
            let file = files
                .entry((metadata.dev(), metadata.ino()))
                .or_insert((0, 0, path));
            file.0 += 1;
            file.1 = file.1.max(metadata.nlink());
        }
        // Never follow symlinks. Seatbelt checks the resolved target at access.
    }
    for (seen, total, path) in files.into_values() {
        anyhow::ensure!(
            seen == total,
            "macOS sandbox cannot permit an external or protected hard-link alias: {}",
            path.display()
        );
    }
    Ok(())
}
