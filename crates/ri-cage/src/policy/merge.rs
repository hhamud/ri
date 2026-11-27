//! Policy merging with precedence:
//! `global default < profile policy < session overrides < tool grants`.
//! Most-specific wins; explicit deny (FsMode::none) always wins; grants are
//! validated against the session ceiling separately (see `grant`).

use crate::policy::schema::{FsMode, FsRule, SessionPolicyDoc};
use std::collections::HashMap;

/// Merge `lower` policies into a base policy in precedence order
/// (each later element overrides earlier ones).
pub fn merge_policies(docs: &[SessionPolicyDoc]) -> SessionPolicyDoc {
    let mut out = SessionPolicyDoc::default();
    for doc in docs {
        overlay(&mut out, doc);
    }
    out
}

fn overlay(base: &mut SessionPolicyDoc, over: &SessionPolicyDoc) {
    if let Some(session) = &over.session {
        base.session = Some(session.clone());
    }
    base.default_deny = over.default_deny;
    // fs: overlay by path (most-specific doc wins); explicit deny always wins.
    let mut by_path: HashMap<String, FsRule> =
        base.fs.drain(..).map(|r| (r.path.clone(), r)).collect();
    for rule in &over.fs {
        match by_path.get_mut(&rule.path) {
            Some(existing) => {
                if existing.mode.is_none() {
                    continue; // explicit deny beats everything
                }
                *existing = rule.clone();
            }
            None => {
                by_path.insert(rule.path.clone(), rule.clone());
            }
        }
    }
    base.fs = by_path.into_values().collect();
    base.net = over.net.clone();
    base.exec = over.exec.clone();
    base.limits = over.limits.clone();
    base.flags = over.flags;
    base.cross_session = over.cross_session.clone();
    base.stateful = over.stateful.clone();
}

/// Deduplicate and canonicalize fs rules; returns (rules, first_error).
pub fn canonicalize_fs(rules: &[FsRule]) -> Vec<FsRule> {
    let mut seen: HashMap<String, FsMode> = HashMap::new();
    let mut order: Vec<String> = Vec::new();
    for r in rules {
        let path = crate::policy::canonical_path(&r.path);
        match seen.get_mut(&path) {
            Some(m) => {
                if m.is_none() {
                    continue; // deny already pinned
                }
                if r.mode.is_none() {
                    *m = FsMode::none();
                } else {
                    *m = r.mode;
                }
            }
            None => {
                seen.insert(path.clone(), r.mode);
                order.push(path);
            }
        }
    }
    order
        .into_iter()
        .map(|p| FsRule {
            path: p.clone(),
            mode: seen[&p],
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::policy::schema::{ExecMode, NetMode, NetPolicy};

    #[test]
    fn overlay_precedence_and_deny_wins() {
        let global = SessionPolicyDoc {
            default_deny: false,
            fs: vec![
                FsRule {
                    path: "/workspace".into(),
                    mode: FsMode::all(),
                },
                FsRule {
                    path: "/usr".into(),
                    mode: FsMode {
                        read: true,
                        write: false,
                        exec: true,
                    },
                },
            ],
            ..Default::default()
        };
        let session = SessionPolicyDoc {
            default_deny: true,
            fs: vec![
                FsRule {
                    path: "/workspace/sub".into(),
                    mode: FsMode {
                        read: true,
                        write: true,
                        exec: false,
                    },
                },
                FsRule {
                    path: "/usr".into(),
                    mode: FsMode::none(),
                }, // deny wins
            ],
            ..Default::default()
        };
        let merged = merge_policies(&[global, session]);
        assert!(merged.default_deny);
        let usr = merged.fs.iter().find(|r| r.path == "/usr").unwrap();
        assert!(usr.mode.is_none(), "explicit deny must survive overlay");
        let sub = merged
            .fs
            .iter()
            .find(|r| r.path == "/workspace/sub")
            .unwrap();
        assert!(sub.mode.write && !sub.mode.exec);
        let ws = merged.fs.iter().find(|r| r.path == "/workspace").unwrap();
        assert_eq!(ws.mode, FsMode::all());
    }

    #[test]
    fn overlay_replaces_whole_sections_from_higher_precedence() {
        // Section-level semantics: a higher-precedence doc replaces the
        // whole section (predictable, easy to reason about). Layers that
        // want to keep lower sections must restate them.
        let profile = SessionPolicyDoc {
            net: NetPolicy {
                mode: NetMode::AllowPublic,
                ..Default::default()
            },
            exec: crate::policy::schema::ExecPolicy {
                mode: ExecMode::AllowDirs,
                dirs: vec!["/usr/bin".into()],
            },
            ..Default::default()
        };
        let session = SessionPolicyDoc {
            net: NetPolicy {
                mode: NetMode::DenyAll,
                ..Default::default()
            },
            ..Default::default()
        };
        let merged = merge_policies(&[profile, session]);
        assert_eq!(merged.net.mode, NetMode::DenyAll);
        // session doc's exec (default) replaced the profile's
        assert_eq!(merged.exec.mode, ExecMode::AllowDirs);
        assert!(merged.exec.dirs.is_empty());
    }

    #[test]
    fn canonicalize_fs_dedupes_and_denies() {
        let rules = vec![
            FsRule {
                path: "/a/./b/".into(),
                mode: FsMode::all(),
            },
            FsRule {
                path: "/a/b".into(),
                mode: FsMode::none(),
            },
            FsRule {
                path: "//a//b//".into(),
                mode: FsMode::all(),
            },
        ];
        let out = canonicalize_fs(&rules);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].path, "/a/b");
        assert!(out[0].mode.is_none());
    }
}
