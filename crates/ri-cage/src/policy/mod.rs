//! ri-cage policy schema, merge rules, compilation, and tool grants.

pub mod compile;
#[cfg(test)]
pub mod fuzz;
pub mod grant;
pub mod merge;
pub mod schema;

pub use compile::{CompiledPolicy, MapUpdate, PathMode};
pub use grant::{GrantRejection, GrantScope};
pub use schema::{
    Caps, CrossSession, ExecPolicy, FsMode, FsRule, Limits, NetEntry, NetMode, NetPolicy,
    PolicyFlags, SessionPolicyDoc, StatefulPolicy, ToolManifest,
};

pub const POLICY_VERSION: u32 = 1;

/// Canonicalizes a path for policy matching: absolute, no trailing slash,
/// components normalized lexically (no symlink resolution — the daemon pins
/// resolved inodes at provisioning time).
pub fn canonical_path(path: &str) -> String {
    use std::path::{Component, PathBuf};
    let p = PathBuf::from(path);
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    let mut s = out.to_string_lossy().to_string();
    if s.is_empty() {
        s = "/".to_string();
    }
    while s.len() > 1 && s.ends_with('/') {
        s.pop();
    }
    s
}

/// True if `child` is `parent` itself or a lexical descendant of `parent`.
/// Both must be canonical (see [`canonical_path`]).
pub fn is_within(child: &str, parent: &str) -> bool {
    if parent == "/" {
        return true;
    }
    child == parent || child.starts_with(&format!("{parent}/"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonicalizes_and_trims() {
        assert_eq!(canonical_path("/a/b/"), "/a/b");
        assert_eq!(canonical_path("/a/./b/../c"), "/a/c");
        assert_eq!(canonical_path("//a///b//"), "/a/b");
        assert_eq!(canonical_path("/a/.."), "/");
    }

    #[test]
    fn within_matches() {
        assert!(is_within("/a/b", "/a"));
        assert!(is_within("/a", "/a"));
        assert!(!is_within("/ab", "/a"));
        assert!(!is_within("/a", "/a/b"));
        assert!(is_within("/a/b", "/"));
    }
}

#[cfg(test)]
mod edge_coverage {
    use crate::policy::compile::{compile_session, CompileError};
    use crate::policy::grant;
    use crate::policy::merge::merge_policies;
    use crate::policy::schema::*;

    /// Compile-error branches: too many rules, oversized path, dns entries.
    #[test]
    fn compile_error_branches() {
        // Too many fs rules.
        let mut fs = Vec::new();
        for i in 0..65 {
            fs.push(FsRule {
                path: format!("/r{i}"),
                mode: FsMode::all(),
            });
        }
        let p = SessionPolicyDoc {
            fs,
            ..Default::default()
        };
        assert!(matches!(
            compile_session(&p, 1),
            Err(CompileError::TooManyRules(65))
        ));

        // Oversized path (PATH_BUF = 256).
        let p = SessionPolicyDoc {
            fs: vec![FsRule {
                path: format!("/{}", "a".repeat(300)),
                mode: FsMode::all(),
            }],
            ..Default::default()
        };
        assert!(matches!(
            compile_session(&p, 1),
            Err(CompileError::PathTooLong(_))
        ));

        // Too many net rules.
        let mut allowlist = Vec::new();
        for i in 0..65u8 {
            allowlist.push(NetEntry {
                addr: format!("10.0.{i}.1").parse().unwrap(),
                prefix_len: Some(32),
                proto: crate::policy::schema::TransportProtocol::Tcp,
                port: 0,
            });
        }
        let p = SessionPolicyDoc {
            net: NetPolicy {
                mode: NetMode::Allowlist,
                allowlist,
                ..Default::default()
            },
            ..Default::default()
        };
        // The net index caps at MAX_RULES (the default DNS rule consumes
        // index 0), so the error reports the cap, not the entry count.
        assert!(matches!(
            compile_session(&p, 1),
            Err(CompileError::TooManyRules(64))
        ));
    }

    /// Custom DNS resolvers compile into extra net rules.
    #[test]
    fn custom_dns_compiles() {
        let p = SessionPolicyDoc {
            net: NetPolicy {
                mode: NetMode::DenyAll,
                dns: vec!["8.8.8.8".parse().unwrap()],
                ..Default::default()
            },
            ..Default::default()
        };
        let updates = compile_session(&p, 1).unwrap();
        // DenyAll + one custom resolver = at least 1 net rule.
        assert!(updates
            .iter()
            .any(|u| matches!(u, crate::policy::compile::MapUpdate::NetRule(_))));
    }

    /// Serde defaults fire when fields are omitted from the TOML.
    #[test]
    fn toml_defaults_fire_on_omitted_fields() {
        let toml = r#"
[[fs]]
path = "/x"
mode = { read = true }
[net]
mode = "allowlist"
[[net.allowlist]]
addr = "10.1.2.3"
[exec]
mode = "allow_dirs"
dirs = ["/usr"]
"#;
        let p: SessionPolicyDoc = toml::from_str(toml).expect("parses");
        assert_eq!(p.version, crate::policy::POLICY_VERSION);
        assert!(p.default_deny, "default_deny defaults true");
        assert_eq!(
            p.net.allowlist[0].proto,
            crate::policy::schema::TransportProtocol::Tcp,
            "default_proto fires"
        );
        assert_eq!(p.net.allowlist[0].port, 0);
        assert_eq!(p.net.allowlist[0].prefix_len, None);
    }

    /// Grant ceiling branches: exec allow-all/deny-all ceilings.
    #[test]
    fn grant_exec_ceiling_branches() {
        use crate::policy::schema::{Caps, ExecMode as EM, ToolManifest};
        let manifest = ToolManifest {
            tool: "t".into(),
            caps: Caps {
                fs: vec![FsRule {
                    path: "/x".into(),
                    mode: FsMode::all(),
                }],
                net: vec![],
                exec_dirs: vec!["/usr/bin".into()],
                rate: vec![],
            },
            ttl: "session".into(),
        };
        let sess = SessionPolicyDoc {
            fs: vec![FsRule {
                path: "/x".into(),
                mode: FsMode::all(),
            }],
            exec: ExecPolicy {
                mode: EM::AllowAll,
                dirs: vec![],
            },
            ..Default::default()
        };
        assert!(
            grant::validate_manifest(&sess, &manifest).is_ok(),
            "allow-all ceiling permits all"
        );

        let sess2 = SessionPolicyDoc {
            fs: vec![FsRule {
                path: "/x".into(),
                mode: FsMode::all(),
            }],
            exec: ExecPolicy {
                mode: EM::DenyAll,
                dirs: vec![],
            },
            ..Default::default()
        };
        assert!(
            grant::validate_manifest(&sess2, &manifest).is_err(),
            "deny-all ceiling denies exec"
        );
    }

    /// Grant scope checks against private addresses must fail.
    #[test]
    fn grant_private_addr_scope_fails() {
        use crate::policy::schema::{Caps, NetEntry, ToolManifest};
        let sess = SessionPolicyDoc {
            net: NetPolicy {
                mode: NetMode::AllowPublic,
                ..Default::default()
            },
            ..Default::default()
        };
        let manifest = ToolManifest {
            tool: "t".into(),
            caps: Caps {
                fs: vec![],
                net: vec![NetEntry {
                    addr: "10.0.0.1".parse().unwrap(),
                    prefix_len: None,
                    proto: crate::policy::schema::TransportProtocol::Tcp,
                    port: 80,
                }],
                exec_dirs: vec![],
                rate: vec![],
            },
            ttl: "once".into(),
        };
        assert!(
            grant::validate_manifest(&sess, &manifest).is_err(),
            "private addr exceeds allow_public ceiling"
        );
    }

    /// Merge precedence: a base layer that carries a session field.
    #[test]
    fn merge_base_layer_with_session() {
        let base = SessionPolicyDoc {
            session: Some("global-sess".into()),
            fs: vec![FsRule {
                path: "/g".into(),
                mode: FsMode::all(),
            }],
            ..Default::default()
        };
        let over = SessionPolicyDoc {
            fs: vec![],
            ..Default::default()
        };
        let merged = merge_policies(&[base, over]);
        assert_eq!(merged.session.as_deref(), Some("global-sess"));
        assert_eq!(merged.fs.len(), 1);
    }

    /// canonical_path: CurDir components and trailing slashes.
    #[test]
    fn canonical_path_curdir_and_trailing_slash() {
        // CurDir components are dropped; relative paths stay relative.
        assert_eq!(crate::policy::canonical_path("./a/b"), "a/b");
        assert_eq!(crate::policy::canonical_path("/a/b/"), "/a/b");
        assert_eq!(crate::policy::canonical_path("/a/././b"), "/a/b");
    }
}
