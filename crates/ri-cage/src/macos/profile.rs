use crate::policy::schema::{CrossSession, ExecMode, FsMode, NetMode, SessionPolicyDoc};
use anyhow::{Context, Result};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

pub const WEB_EGRESS_PORTS: [u16; 2] = [443, 80];

const DNS_SOCKET: &str = "/private/var/run/mDNSResponder";
const DNS_PORT: u16 = 53;

fn quoted(path: &Path) -> Result<String> {
    let value = path.to_str().context("macOS sandbox paths must be UTF-8")?;
    anyhow::ensure!(
        !value.chars().any(char::is_control),
        "sandbox paths cannot contain control characters"
    );
    Ok(format!(
        "\"{}\"",
        value.replace('\\', "\\\\").replace('"', "\\\"")
    ))
}

fn canonical_deny(path: &Path) -> Result<PathBuf> {
    match std::fs::canonicalize(path) {
        Ok(path) => Ok(path),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            let parent = path.parent().context("deny path has no parent")?;
            Ok(canonical_deny(parent)?.join(path.file_name().context("deny path has no name")?))
        }
        Err(err) => Err(err).context("resolve sandbox deny path"),
    }
}

pub(super) fn resolve_rules(policy: &SessionPolicyDoc) -> Result<BTreeMap<PathBuf, FsMode>> {
    let mut rules = BTreeMap::new();
    for rule in &policy.fs {
        let path = Path::new(&rule.path);
        anyhow::ensure!(path.is_absolute(), "macOS sandbox paths must be absolute");
        anyhow::ensure!(
            !rule.path.contains(['*', '?']),
            "macOS sandbox does not accept wildcard paths"
        );
        let path = if rule.mode.is_none() {
            canonical_deny(path)?
        } else {
            match std::fs::canonicalize(path) {
                Ok(path) => path,
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
                Err(err) => return Err(err).context("resolve sandbox allow path"),
            }
        };
        anyhow::ensure!(
            rule.mode.is_none() || path.as_path() != Path::new("/"),
            "macOS cannot grant access to the filesystem root"
        );
        let mode = rules.entry(path).or_insert(rule.mode);
        if !mode.is_none() {
            *mode = rule.mode;
        }
    }
    Ok(rules)
}

pub fn compile_profile(policy: &SessionPolicyDoc) -> Result<String> {
    compile_profile_with_localhost(policy, false)
}

pub fn compile_profile_with_localhost(
    policy: &SessionPolicyDoc,
    allow_localhost: bool,
) -> Result<String> {
    compile_profile_inner(policy, allow_localhost, None)
}

pub fn compile_worker_profile(policy: &SessionPolicyDoc, worker_bin: &Path) -> Result<String> {
    let worker_bin =
        std::fs::canonicalize(worker_bin).context("resolve macOS caged worker binary")?;
    let mut hardened = policy.clone();
    hardened.net.mode = NetMode::DenyAll;
    hardened.net.dns.clear();
    hardened.net.allowlist.clear();
    hardened.flags.connect_loopback = false;
    hardened.flags.bind_loopback = false;
    hardened.exec.mode = ExecMode::DenyAll;
    compile_profile_inner(&hardened, false, Some(&worker_bin))
}

fn compile_profile_inner(
    policy: &SessionPolicyDoc,
    allow_localhost: bool,
    worker_bin: Option<&Path>,
) -> Result<String> {
    anyhow::ensure!(
        policy.version == crate::policy::POLICY_VERSION,
        "unsupported cage policy version"
    );
    anyhow::ensure!(policy.default_deny, "macOS requires default_deny=true");
    anyhow::ensure!(policy.fs.len() <= 64, "too many macOS filesystem rules");
    anyhow::ensure!(
        policy.limits == Default::default(),
        "macOS sandbox cannot enforce aggregate cgroup resource limits"
    );
    anyhow::ensure!(
        policy.cross_session == CrossSession::Blind,
        "macOS sandbox does not support cross-session grants"
    );
    anyhow::ensure!(
        policy.stateful == Default::default() && !policy.flags.fd_registry,
        "macOS sandbox does not support stateful fd/rate policies"
    );
    anyhow::ensure!(!policy.flags.connect_loopback && !policy.flags.bind_loopback,
        "macOS sandbox cannot enforce session-owned loopback; disable loopback in Development settings");
    anyhow::ensure!(
        !policy.flags.raw_sockets && !policy.flags.allow_jit,
        "macOS sandbox does not support raw-socket or JIT grants"
    );
    anyhow::ensure!(
        !matches!(policy.net.mode, NetMode::Allowlist),
        "macOS sandbox cannot filter by address; use hermetic or unfiltered networking"
    );
    anyhow::ensure!(
        policy.net.mode != NetMode::DenyAll || policy.net.dns.is_empty(),
        "macOS sandbox cannot grant DNS exceptions inside a hermetic posture; use unfiltered networking"
    );

    let mut out = String::from(
        "(version 1)\n(deny default)\n\
        (allow file-read* (literal \"/\"))\n",
    );
    if worker_bin.is_none() {
        out.push_str("(allow process-fork)\n");
    }
    out.push_str(
        "(allow signal (target self) (target children))\n\
        (allow sysctl-read (sysctl-name \"hw.ncpu\") (sysctl-name \"hw.activecpu\")\n\
          (sysctl-name \"hw.memsize\") (sysctl-name \"hw.pagesize\") (sysctl-name \"hw.pagesize_compat\") (sysctl-name \"kern.osrelease\") (sysctl-name \"kern.osversion\"))\n",
    );
    if let Some(bin) = worker_bin {
        let quoted_bin = quoted(bin)?;
        for parent in bin.ancestors().skip(1) {
            out.push_str(&format!(
                "(allow file-read-metadata (literal {}))\n",
                quoted(parent)?
            ));
        }
        out.push_str(&format!(
            "(allow file-read* file-map-executable process-exec (literal {quoted_bin}))\n"
        ));
        out.push_str(
            "(allow file-read* file-map-executable (subpath \"/usr/lib\") (subpath \"/System/Library\"))\n",
        );
    }
    match policy.net.mode {
        NetMode::DenyAll => {}
        NetMode::AllowPublic => out.push_str(&format!(
            "(allow network-outbound\n        (literal \"{DNS_SOCKET}\")\n        (remote tcp {})\n        (remote udp \"*:{DNS_PORT}\"))\n",
            WEB_EGRESS_PORTS
                .iter()
                .map(|port| format!("\"*:{port}\""))
                .collect::<Vec<_>>()
                .join(" ")
        )),
        NetMode::AllowAll => out.push_str("(allow network-outbound)\n"),
        NetMode::Allowlist => {
            anyhow::bail!("macOS sandbox cannot filter by address; use hermetic or unfiltered networking")
        }
    }
    if allow_localhost && !matches!(policy.net.mode, NetMode::AllowAll) {
        out.push_str("(allow network-outbound (remote ip \"localhost:*\"))\n");
    }
    if !matches!(policy.net.mode, NetMode::DenyAll) {
        out.push_str(
            "(allow mach-lookup (global-name \"com.apple.trustd\") (global-name \"com.apple.trustd.agent\"))\n",
        );
    }
    let rules = resolve_rules(policy)?;
    for (path, mode) in &rules {
        let subtree = format!("(subpath {})", quoted(path)?);
        if mode.is_none() {
            out.push_str(&format!(
                "(deny file-read* file-write* file-link file-map-executable process-exec {subtree})\n"
            ));
            continue;
        }
        let children: Vec<_> = rules
            .keys()
            .filter(|child| *child != path && child.starts_with(path))
            .collect();
        let filter = if children.is_empty() {
            subtree
        } else {
            let mut filter = format!("(require-all {subtree}");
            for child in children {
                filter.push_str(&format!(" (require-not (subpath {}))", quoted(child)?));
            }
            filter.push(')');
            filter
        };
        for parent in path.ancestors().skip(1) {
            out.push_str(&format!(
                "(allow file-read-metadata (literal {}))\n",
                quoted(parent)?
            ));
        }
        if mode.read {
            out.push_str(&format!("(allow file-read* {filter})\n"));
        }
        if mode.write {
            anyhow::ensure!(
                path.as_path() != Path::new("/"),
                "macOS cannot grant writes to the filesystem root"
            );
            out.push_str(&format!("(allow file-write* file-link {filter})\n"));
        }
        let executable = match policy.exec.mode {
            ExecMode::DenyAll => false,
            ExecMode::AllowAll => mode.read,
            ExecMode::AllowDirs => mode.exec && mode.read,
        };
        if executable {
            out.push_str(&format!(
                "(allow process-exec file-map-executable {filter})\n"
            ));
        }
    }

    for rule in &policy.fs {
        if rule.mode.is_none() {
            continue;
        }
        for path in Path::new(&rule.path).ancestors() {
            out.push_str(&format!(
                "(allow file-read-metadata (literal {}))\n",
                quoted(path)?
            ));
        }
    }
    anyhow::ensure!(out.len() <= 64 * 1024, "macOS profile exceeds size limit");
    Ok(out)
}

pub fn compile_guarded_host_profile(denied_paths: &[PathBuf]) -> Result<String> {
    let mut out = String::from("(version 1)\n(allow default)\n");
    let mut seen = std::collections::BTreeSet::new();
    for raw in denied_paths {
        anyhow::ensure!(raw.is_absolute(), "macOS deny paths must be absolute");
        if let Ok(canon) = canonical_deny(raw) {
            if canon != Path::new("/") {
                seen.insert(canon);
            }
        }
        if raw != Path::new("/") {
            seen.insert(raw.clone());
        }
    }
    for path in seen {
        let subtree = format!("(subpath {})", quoted(&path)?);
        out.push_str(&format!(
            "(deny file-read* file-write* file-link file-map-executable process-exec {subtree})\n"
        ));
    }
    anyhow::ensure!(out.len() <= 64 * 1024, "macOS profile exceeds size limit");
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::policy::schema::{FsMode, FsRule};

    pub(super) fn policy(root: &Path) -> SessionPolicyDoc {
        let mut policy = SessionPolicyDoc::default();
        policy.net.mode = NetMode::DenyAll;
        policy.fs.push(FsRule {
            path: root.to_string_lossy().into(),
            mode: FsMode::all(),
        });
        policy
    }

    #[test]
    fn unsupported_policies_fail_before_execution() {
        let root = tempfile::tempdir().unwrap();
        let base = policy(root.path());
        let mut cases = Vec::new();
        let mut p = base.clone();
        p.net.mode = NetMode::Allowlist;
        p.net.allowlist.push(crate::policy::schema::NetEntry {
            addr: "10.0.0.1".parse().unwrap(),
            prefix_len: None,
            proto: crate::policy::schema::TransportProtocol::Tcp,
            port: 0,
        });
        cases.push(p);
        let mut p = base.clone();
        p.net.dns = vec!["127.0.0.1".parse().unwrap()];
        cases.push(p);
        let mut p = base.clone();
        p.flags.connect_loopback = true;
        cases.push(p);
        let mut p = base.clone();
        p.limits.pids_max = Some(256);
        cases.push(p);
        let mut p = base.clone();
        p.default_deny = false;
        cases.push(p);
        let mut p = base.clone();
        p.fs[0].path = "relative".into();
        cases.push(p);
        for policy in cases {
            assert!(compile_profile(&policy).is_err());
        }
    }

    #[test]
    fn hermetic_and_the_two_egress_scopes_are_enforced_by_the_profile() {
        let root = tempfile::tempdir().unwrap();
        let base = policy(root.path());

        let hermetic = compile_profile(&base).unwrap();
        assert!(hermetic.contains("(deny default)"));
        assert!(!hermetic.contains("(allow network"));
        assert!(
            !hermetic.contains("mach-lookup"),
            "a hermetic session gains nothing: {hermetic}"
        );

        let mut web = base.clone();
        web.net.mode = NetMode::AllowPublic;
        web.net.dns = vec!["127.0.0.1".parse().unwrap()];
        web.net.allowlist.push(crate::policy::schema::NetEntry {
            addr: "10.0.0.1".parse().unwrap(),
            prefix_len: None,
            proto: crate::policy::schema::TransportProtocol::Tcp,
            port: 0,
        });
        let compiled = compile_profile(&web).unwrap();
        assert!(
            compiled.contains("(remote tcp \"*:443\" \"*:80\")"),
            "{compiled}"
        );
        assert!(
            compiled.contains(&format!("(literal \"{DNS_SOCKET}\")")),
            "resolution needs the resolver socket: {compiled}"
        );
        assert!(
            compiled.contains(&format!("(remote udp \"*:{DNS_PORT}\")")),
            "{compiled}"
        );
        assert!(
            compiled.contains(
                "(allow mach-lookup (global-name \"com.apple.trustd\") (global-name \"com.apple.trustd.agent\"))"
            ),
            "{compiled}"
        );
        assert!(
            !compiled.contains("(allow network-outbound)\n"),
            "{compiled}"
        );
        assert!(
            !compiled.contains("10.0.0.1"),
            "an allowlist cannot be enforced"
        );

        let mut all = base.clone();
        all.net.mode = NetMode::AllowAll;
        let compiled = compile_profile(&all).unwrap();
        assert!(
            compiled.contains("(allow network-outbound)\n"),
            "{compiled}"
        );
        assert!(compiled.contains("com.apple.trustd"), "{compiled}");
        assert!(!compiled.contains("\"*:443\""), "{compiled}");
    }

    #[test]
    fn denies_and_quoted_paths_cannot_inject_grants() {
        let root = tempfile::tempdir().unwrap();
        let hostile = root.path().join("quoted\" (allow default) ");
        std::fs::create_dir(&hostile).unwrap();
        let mut p = policy(&hostile);
        p.fs.push(FsRule {
            path: hostile.join("secret").to_string_lossy().into(),
            mode: FsMode::none(),
        });
        let compiled = compile_profile(&p).unwrap();
        assert!(compiled.contains("quoted\\\" (allow default) "));
        assert!(compiled
            .contains("(deny file-read* file-write* file-link file-map-executable process-exec"));
        assert!(!compiled.contains("(allow network"));
    }

    #[test]
    fn worker_profile_is_hermetic_no_fork_and_execs_only_worker_bin() {
        let root = tempfile::tempdir().unwrap();
        let worker_bin = root.path().join("ri-cage-worker");
        std::fs::write(&worker_bin, b"stub").unwrap();
        let canon_worker = std::fs::canonicalize(&worker_bin).unwrap();

        let mut p = policy(root.path());
        p.net.mode = NetMode::AllowAll;
        p.net.dns = vec!["1.1.1.1".parse().unwrap()];
        p.flags.connect_loopback = true;
        p.fs.push(FsRule {
            path: "/usr/bin".into(),
            mode: FsMode {
                read: true,
                write: false,
                exec: true,
            },
        });

        let compiled = compile_worker_profile(&p, &worker_bin).unwrap();
        assert!(compiled.contains("(deny default)"), "{compiled}");
        assert!(!compiled.contains("(allow network"), "{compiled}");
        assert!(!compiled.contains("com.apple.trustd"), "{compiled}");
        assert!(!compiled.contains("process-fork"), "{compiled}");
        assert!(
            !compiled.contains("process-exec (subpath"),
            "worker profile must never grant directory-wide process-exec: {compiled}"
        );
        assert!(
            compiled.contains(&format!(
                "(allow file-read* file-map-executable process-exec (literal \"{}\"))",
                canon_worker.display()
            )),
            "worker profile must grant literal process-exec on worker_bin: {compiled}"
        );
        assert!(
            compiled.contains("(allow file-read* file-map-executable (subpath \"/usr/lib\")"),
            "worker profile must allow dyld shared libraries: {compiled}"
        );
    }
}
