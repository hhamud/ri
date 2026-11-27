use crate::policy::schema::{CrossSession, ExecMode, FsMode, NetMode, SessionPolicyDoc};
use anyhow::{Context, Result};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

/// The destination ports a `public` posture grants on this backend.
///
/// Seatbelt can scope outbound connections by destination port but not by
/// address class, so `public` here is web egress: HTTPS and plain HTTP, the
/// ports a Git remote, package registry or API client needs. Every other port —
/// including host services on the loopback interface — is denied. `all` is the
/// explicit unrestricted request; `hermetic` grants nothing.
pub const WEB_EGRESS_PORTS: [u16; 2] = [443, 80];

/// Name resolution is part of web egress on macOS, and it is not a TCP port:
/// `getaddrinfo` reaches the system resolver over a unix socket, which a
/// port-scoped grant would otherwise exclude (measured: without it, a caged
/// `curl https://api.github.com` fails with "Could not resolve host"). Direct
/// UDP/53 queries are granted too, because clients that carry their own
/// resolver never touch the system socket.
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

/// Resolve the nearest existing ancestor, including symlinks, for deny rules
/// whose final component does not exist yet. Allow rules require an existing path.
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

/// Shared resolved rules keep profile grants and hard-link preflight in sync.
pub(super) fn resolve_rules(policy: &SessionPolicyDoc) -> Result<BTreeMap<PathBuf, FsMode>> {
    // Resolve before deduplicating: different spellings and symlinks can name
    // the same subtree. As in the shared compiler, the last mode wins unless
    // an explicit deny has already pinned that path.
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

/// Compile the common cage document into a deny-by-default Seatbelt profile.
/// This deliberately does not promise cgroup limits or session-owned loopback.
pub fn compile_profile(policy: &SessionPolicyDoc) -> Result<String> {
    compile_profile_with_localhost(policy, false)
}

/// Like [`compile_profile`], plus an opt-in grant for connecting to host
/// `localhost` TCP services (used by `SessionAccessMode::Custom` when the user
/// enables local dev/LLM server access).
pub fn compile_profile_with_localhost(
    policy: &SessionPolicyDoc,
    allow_localhost: bool,
) -> Result<String> {
    compile_profile_inner(policy, allow_localhost, None)
}

/// Compile a hardened Seatbelt profile specifically for `ri-cage-worker`:
/// - Strictly **Hermetic** (zero outbound network, zero DNS, zero localhost,
///   zero `trustd` mach-lookup), regardless of the session's `bash` network mode.
/// - **No `process-fork`** (worker only uses in-process threads).
/// - **`process-exec` granted ONLY on `worker_bin`** itself (never `/bin`,
///   `/usr/bin`, or workspace binaries), while keeping read-only `file-map-executable`
///   for dyld system libraries (`/usr/lib`, `/System/Library`).
/// - Preserves the session's exact filesystem allow/deny rules.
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
    // Seatbelt has no address filter, but it can scope egress by destination
    // port. `public` therefore means web egress — the ports a package manager,
    // a Git remote or an API client needs — rather than every port on every
    // address; `all` is the explicit unrestricted request. A `dns` list adds
    // nothing at either scope (resolution is delegated to the host resolver,
    // outside this profile) and allowlist entries cannot restrict what the mode
    // permits, so neither is emitted.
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
    // Clients that load the system trust store themselves — every Go build, and
    // therefore `gh` — ask trustd for it instead of reading the keychain. With
    // egress but without this they fail every HTTPS request with
    // `x509: OSStatus -26276` while the TCP connection itself succeeds, which is
    // what makes `gh` report a valid token as invalid. Measured down to these
    // two services: trustd alone, or securityd, ocspd or opendirectoryd alone,
    // do not clear it. Hermetic keeps no new grant.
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
        // Seatbelt combines matching grants. Restrict each grant to the portion
        // of its subtree for which it is the most-specific filesystem rule.
        // Otherwise a parent could restore read/exec removed by a child, or a
        // read-only parent deny could prevent a writable child exception.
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
        // Only ancestor metadata is needed for getcwd and path traversal.
        // This does not grant directory contents or file data outside a rule.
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
            // file-link authorizes the source inode. Creating the destination
            // independently needs file-write-create in its writable parent.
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

    // Canonicalizing a rule drops the path as the policy spelled it, but tools
    // still traverse the spelled path: `etc` and `var` are symlinks into
    // `private`, so a lookup of `/etc/gitconfig` reads the `etc` link first.
    // Denying that read fails EPERM instead of ENOENT — Apple's /usr/bin
    // developer shims readlink /var/select/developer_dir and abort on EPERM,
    // and Git treats an unreadable /etc/gitconfig as fatal. Allow metadata
    // reads on each spelled rule path and its ancestors too (metadata only:
    // no contents, no children).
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

/// Compile an allow-by-default Seatbelt profile for `FullHost` mode with
/// Credential Guard enabled: every host operation is permitted except reading,
/// modifying, linking, or executing anything under `denied_paths` (e.g.
/// `~/.ssh`, `~/Library/Keychains`, `protected_paths`, and `ri`'s database).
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

        // Hermetic: the deny default stands, with no network grant at all.
        let hermetic = compile_profile(&base).unwrap();
        assert!(hermetic.contains("(deny default)"));
        assert!(!hermetic.contains("(allow network"));
        assert!(
            !hermetic.contains("mach-lookup"),
            "a hermetic session gains nothing: {hermetic}"
        );

        // Public: web egress only, scoped by destination port. A `dns` list or
        // allowlist entries cannot narrow a port scope and are not emitted.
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
        // TLS clients that load the system trust store themselves need trustd,
        // or every HTTPS request fails with `x509: OSStatus -26276`.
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

        // All: the explicit unrestricted request.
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
        // Even if the caller passes a permissive session policy (AllowAll net,
        // writable+exec workspace, extra exec dir), compile_worker_profile must
        // strip network, localhost, trustd, process-fork, and directory exec.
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
