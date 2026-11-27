//! Persisted session registry: survives daemon restarts and `ripd reload`.
//!
//! The pinned maps keep the *enforcement* state; this JSON file restores
//! *manageability* (spawn/kill/deprovision/audit attribution) after a
//! restart. Pure functions here are unit-fuzzable without a kernel.

use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result};

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq)]
pub struct RegistryEntry {
    pub id: String,
    pub uid: u32,
    pub gid: u32,
    pub cgroup_path: String,
    pub cgroup_id: u64,
    pub default_timeout_secs: u64,
    /// The policy document (TOML) this session was provisioned with, so a
    /// restarted daemon can re-derive status/push-policy behavior.
    #[serde(default)]
    pub policy_toml: String,
    /// Compiled path rules, kept so map entries can be removed exactly on
    /// deprovision or replaced on push-policy after a restart.
    #[serde(default)]
    pub path_rules: Vec<crate::policy::compile::PathRuleUpdate>,
}

/// Load entries from the registry file. Missing or corrupt files yield an
/// empty registry (a fresh start), never an error that blocks boot.
pub fn load(path: &Path) -> Vec<RegistryEntry> {
    let Ok(raw) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    // Primary format: a JSON array (what `save` writes). Fallback: a
    // concatenated stream of objects — defensive, so hand-edited or
    // partially-corrupt registries still yield whatever entries parse (a
    // broken registry only costs manageability of some sessions, never
    // enforcement).
    if let Ok(entries) = serde_json::from_str::<Vec<RegistryEntry>>(&raw) {
        return entries;
    }
    // Recover independently so one corrupt line cannot poison the rest of
    // a hand-edited registry.
    raw.lines()
        .filter_map(|line| serde_json::from_str::<RegistryEntry>(line).ok())
        .collect()
}

/// Write the registry atomically (temp file + rename).
pub fn save(path: &Path, entries: &[RegistryEntry]) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).context("create registry dir")?;
    }
    let tmp = path.with_extension("json.tmp");
    let raw = serde_json::to_vec(entries).context("serialize registry")?;
    std::fs::write(&tmp, raw).context("write registry temp")?;
    std::fs::rename(&tmp, path).context("rename registry into place")?;
    Ok(())
}

/// Rehydrate entries into sessions, keeping only those whose kernel state
/// is intact. `cgroup_alive` checks the cgroup directory; `map_alive`
/// checks the SESSIONS map entry.
pub fn rehydrate<F, G>(
    entries: Vec<RegistryEntry>,
    mut cgroup_alive: F,
    mut map_alive: G,
) -> Vec<RegistryEntry>
where
    F: FnMut(&RegistryEntry) -> bool,
    G: FnMut(&RegistryEntry) -> bool,
{
    entries
        .into_iter()
        .filter(|e| cgroup_alive(e) && map_alive(e))
        .collect()
}

/// The cgroup directory still exists and is a real cgroup?
pub fn cgroup_alive(entry: &RegistryEntry) -> bool {
    PathBuf::from(&entry.cgroup_path)
        .join("cgroup.procs")
        .exists()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: &str, cgid: u64) -> RegistryEntry {
        RegistryEntry {
            id: id.to_string(),
            uid: 0,
            gid: 0,
            cgroup_path: format!("/sys/fs/cgroup/ri.slice/ri.session.{id}"),
            cgroup_id: cgid,
            default_timeout_secs: 30,
            policy_toml: String::new(),
            path_rules: Vec::new(),
        }
    }

    #[test]
    fn roundtrip_preserves_entries() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sessions.json");
        let entries = vec![entry("a", 1), entry("b", 2)];
        save(&path, &entries).unwrap();
        assert_eq!(load(&path), entries);
    }

    #[test]
    fn missing_file_is_empty_registry() {
        let dir = tempfile::tempdir().unwrap();
        assert!(load(&dir.path().join("nope.json")).is_empty());
    }

    #[test]
    fn corrupt_file_keeps_valid_entries() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sessions.json");
        std::fs::write(&path, "{\"id\":\"broken\"}\n{\"id\":\"ok\",\"uid\":0,\"gid\":0,\"cgroup_path\":\"/x\",\"cgroup_id\":1,\"default_timeout_secs\":5}\n").unwrap();
        let loaded = load(&path);
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].id, "ok");
    }

    #[test]
    fn rehydrate_filters_by_kernel_state() {
        let entries = vec![
            entry("alive", 1),
            entry("dead-cgroup", 2),
            entry("dead-map", 3),
        ];
        let kept = rehydrate(entries, |e| e.id != "dead-cgroup", |e| e.id != "dead-map");
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].id, "alive");
    }

    #[test]
    fn save_to_impossible_path_errors() {
        let dir = tempfile::tempdir().unwrap();
        // The registry path itself is a directory: write must fail, and the
        // error must propagate (the daemon logs and continues).
        let err = save(dir.path(), &[entry("x", 1)]);
        assert!(err.is_err());
    }

    #[test]
    fn cgroup_alive_checks_procs_file() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("cgroup.procs"), "").unwrap();
        let mut e = entry("x", 1);
        e.cgroup_path = dir.path().display().to_string();
        assert!(cgroup_alive(&e));
        e.cgroup_path = "/sys/fs/cgroup/definitely/not/here".into();
        assert!(!cgroup_alive(&e));
    }
}

/// Seeded pseudo-fuzzers for the registry layer (RI_FUZZ_ITERS, default
/// 5_000): hostile bytes on disk and hostile entry fields must never panic
/// and must never yield an entry that does not round-trip exactly.
#[cfg(test)]
pub mod fuzz {
    use super::*;

    struct Rng(u64);
    impl Rng {
        fn new(seed: u64) -> Self {
            Self(seed.wrapping_mul(0x9E3779B97F4A7C15) | 1)
        }
        fn next(&mut self) -> u64 {
            let mut x = self.0;
            x ^= x >> 12;
            x ^= x << 25;
            x ^= x >> 27;
            self.0 = x;
            x.wrapping_mul(0x2545F4914F6CDD1D)
        }
        fn below(&mut self, n: u64) -> u64 {
            self.next() % n.max(1)
        }
    }

    fn iters() -> u64 {
        std::env::var("RI_FUZZ_ITERS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(5_000)
    }

    fn hostile_string(rng: &mut Rng, max_len: usize) -> String {
        const HOSTILE: &[char] = &[
            '"', '\'', '\\', '\n', '\t', '\r', '\u{0}', '[', ']', '{', '}', 'é', '🦀', '\u{7f}',
        ];
        let len = rng.below(max_len as u64 + 1) as usize;
        let mut s = String::new();
        for _ in 0..len {
            if rng.below(4) == 0 {
                s.push(HOSTILE[rng.below(HOSTILE.len() as u64) as usize]);
            } else {
                s.push(char::from_u32(32 + rng.below(95) as u32).unwrap());
            }
        }
        s
    }

    fn random_entry(rng: &mut Rng) -> RegistryEntry {
        RegistryEntry {
            id: hostile_string(rng, 32),
            uid: rng.below(u32::MAX as u64) as u32,
            gid: rng.below(u32::MAX as u64) as u32,
            cgroup_path: hostile_string(rng, 64),
            cgroup_id: rng.next(),
            default_timeout_secs: rng.below(1_000_000),
            policy_toml: hostile_string(rng, 48),
            path_rules: (0..rng.below(3) as usize)
                .map(|_| crate::policy::compile::PathRuleUpdate {
                    cgroup_id: rng.next(),
                    index: rng.below(64) as u32,
                    prefix: hostile_string(rng, 32),
                    mode: rng.below(8) as u8,
                })
                .collect(),
        }
    }

    #[test]
    fn fuzz_registry_roundtrip() {
        let mut rng = Rng::new(0x5E5510_5E5510);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sessions.json");
        for i in 0..iters() {
            let n = rng.below(6) as usize;
            let entries: Vec<RegistryEntry> = (0..n).map(|_| random_entry(&mut rng)).collect();
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                save(&path, &entries).expect("save must succeed");
                let loaded = load(&path);
                assert_eq!(loaded, entries, "roundtrip mismatch at iter {i}");
                // Rehydrate with random predicates must be total.
                let keep_cg = rng.below(2) == 0;
                let keep_map = rng.below(2) == 0;
                let kept = rehydrate(loaded, |_| keep_cg, |_| keep_map);
                assert!(kept.len() <= n);
            }));
            assert!(outcome.is_ok(), "registry fuzz failed at iter {i}");
        }
    }

    #[test]
    fn fuzz_registry_loads_hostile_bytes() {
        let mut rng = Rng::new(0xC0FFEE_00FFEE);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sessions.json");
        for i in 0..iters().min(2_000) {
            let mut bytes: Vec<u8> = Vec::new();
            for _ in 0..rng.below(256) {
                bytes.push(rng.below(256) as u8);
            }
            std::fs::write(&path, &bytes).unwrap();
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let loaded = load(&path);
                // Whatever parsed must round-trip through save/load.
                if !loaded.is_empty() {
                    save(&path, &loaded).expect("save parsed entries");
                    assert_eq!(load(&path), loaded, "re-load mismatch at iter {i}");
                }
            }));
            assert!(
                outcome.is_ok(),
                "hostile registry bytes panicked at iter {i}"
            );
        }
    }
}
