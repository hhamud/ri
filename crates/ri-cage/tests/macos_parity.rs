//! Native macOS parity TARGET contracts. This suite is intentionally red until
//! implementation catches up. No ignores, fake enforcement or unrestricted fallback.
#![cfg(all(target_os = "macos", feature = "macos-sandbox"))]
#[path = "support/native_harness.rs"]
mod harness;
use harness::*;
use ri_cage::policy::schema::{FsMode, FsRule, NetEntry, NetMode};
use std::{net::TcpListener, time::Duration};

// P1/R5: independently enumerated address classes, not the Linux classifier.
#[tokio::test]
async fn public_network_matches_ipv4_ipv6_and_mapped_address_classes() {
    if !ri_cage::macos::available() {
        eprintln!("skipping: kernel Seatbelt activation unavailable");
        return;
    }
    let f = Fixture::new();
    let mut failures = Vec::new();
    let mut reached = 0;
    for (host, public) in [
        ("192.0.2.1", true),
        ("198.51.100.1", true),
        ("203.0.113.1", true),
        ("10.0.0.1", false),
        ("172.16.0.1", false),
        ("172.31.255.254", false),
        ("192.168.1.1", false),
        ("100.64.0.1", false),
        ("169.254.1.1", false),
        ("127.0.0.1", false),
        ("2001:db8::1", true),
        ("::1", false),
        ("fc00::1", false),
        ("::ffff:192.0.2.1", true),
        ("::ffff:127.0.0.1", false),
    ] {
        let mut p = f.policy.clone();
        p.net.mode = NetMode::AllowPublic;
        match f
            .run("public", &p, &format!("./probe connect udp {host} 43210"))
            .await
        {
            Ok(out) => {
                reached += 1;
                if public {
                    out.allowed();
                } else {
                    out.denied();
                }
            }
            Err(err) => failures.push(format!("{host}: {err:#}")),
        }
    }
    assert!(
        failures.is_empty(),
        "R5 POLICY_ADMISSION_GAP ({reached}/15 operations reached): {failures:#?}"
    );
    assert_eq!(reached, 15);
}

#[tokio::test]
async fn allowlist_matches_cidr_prefix_port_and_transport_boundaries() {
    if !ri_cage::macos::available() {
        eprintln!("skipping: kernel Seatbelt activation unavailable");
        return;
    }
    let f = Fixture::new();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let other = if port == 65535 { port - 1 } else { port + 1 };
    let mut failures = Vec::new();
    let mut reached = 0;
    for (addr, prefix, proto, rule_port, target, transport, target_port, allowed) in [
        ("127.0.0.1", 32, "tcp", port, "127.0.0.1", "tcp", port, true),
        (
            "127.0.0.1",
            32,
            "tcp",
            port,
            "127.0.0.1",
            "udp",
            port,
            false,
        ),
        (
            "127.0.0.1",
            32,
            "tcp",
            port,
            "127.0.0.1",
            "tcp",
            other,
            false,
        ),
        ("127.0.0.1", 32, "udp", port, "127.0.0.1", "udp", port, true),
        ("127.0.0.0", 24, "udp", 0, "127.0.0.255", "udp", other, true),
        ("127.0.0.0", 24, "udp", 0, "127.0.1.1", "udp", other, false),
        ("127.0.0.1", 32, "any", 0, "127.0.0.1", "udp", other, true),
        (
            "127.0.0.1",
            32,
            "udp",
            port,
            "::ffff:127.0.0.1",
            "udp",
            port,
            true,
        ),
        ("::1", 128, "udp", port, "::1", "udp", port, true),
        ("::1", 128, "udp", port, "::1", "udp", other, false),
    ] {
        let mut p = f.policy.clone();
        p.net.mode = NetMode::Allowlist;
        p.net.allowlist.push(NetEntry {
            addr: addr.parse().unwrap(),
            prefix_len: Some(prefix),
            proto: match proto {
                "tcp" => ri_cage::policy::schema::TransportProtocol::Tcp,
                "udp" => ri_cage::policy::schema::TransportProtocol::Udp,
                "any" => ri_cage::policy::schema::TransportProtocol::Any,
                _ => panic!("fixture contains an unsupported protocol: {proto}"),
            },
            port: rule_port,
        });
        match f.run("allowlist",&p,&format!("./probe connect {transport} {target} {target_port}")).await {
            Ok(out)=>{reached+=1;if allowed{out.allowed();}else{out.denied();}},
            Err(err)=>failures.push(format!("{addr}/{prefix} {proto}:{rule_port} -> {transport} {target}:{target_port}: {err:#}")),
        }
    }
    assert!(
        failures.is_empty(),
        "R5 POLICY_ADMISSION_GAP ({reached}/10 operations reached): {failures:#?}"
    );
    assert_eq!(reached, 10);
}

#[tokio::test]
async fn allow_all_can_connect_to_an_explicit_host_listener() {
    if !ri_cage::macos::available() {
        eprintln!("skipping: kernel Seatbelt activation unavailable");
        return;
    }
    let f = Fixture::new();
    let mut p = f.policy.clone();
    p.net.mode = NetMode::AllowAll;
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    f.run(
        "all",
        &p,
        &format!(
            "./probe connect tcp 127.0.0.1 {}",
            listener.local_addr().unwrap().port()
        ),
    )
    .await
    .expect("R5 allow-all must launch")
    .allowed();
    assert!(
        listener.accept().is_ok(),
        "allowed connect did not reach the actual listener"
    );
}

#[tokio::test]
async fn hermetic_network_blocks_host_tcp_and_ipv4_ipv6_udp() {
    if !ri_cage::macos::available() {
        eprintln!("skipping: kernel Seatbelt activation unavailable");
        return;
    }
    let f = Fixture::new();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    f.run(
        "hermetic",
        &f.policy,
        &format!(
            "./probe connect tcp 127.0.0.1 {}",
            listener.local_addr().unwrap().port()
        ),
    )
    .await
    .unwrap()
    .denied();
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
    for host in ["127.0.0.1", "::1", "::ffff:127.0.0.1", "192.0.2.1"] {
        f.run(
            "hermetic",
            &f.policy,
            &format!("./probe connect udp {host} 43210"),
        )
        .await
        .unwrap()
        .denied();
    }
}

#[tokio::test]
async fn dns_exception_is_exact_udp_53_without_opening_other_ports() {
    if !ri_cage::macos::available() {
        eprintln!("skipping: kernel Seatbelt activation unavailable");
        return;
    }
    let f = Fixture::new();
    let mut p = f.policy.clone();
    p.net.dns = vec!["127.0.0.1".parse().unwrap(), "::1".parse().unwrap()];
    f.admitted(&p, "R5 DNS");
    for host in ["127.0.0.1", "::1"] {
        f.run("dns", &p, &format!("./probe connect udp {host} 53"))
            .await
            .unwrap()
            .allowed();
        f.run("dns", &p, &format!("./probe connect udp {host} 54"))
            .await
            .unwrap()
            .denied();
    }
    f.run("dns", &p, "./probe connect udp 127.0.0.2 53")
        .await
        .unwrap()
        .denied();
}

async fn listener(
    f: &Fixture,
    session: &str,
    p: &ri_cage::policy::SessionPolicyDoc,
    host: &str,
    suffix: &str,
) -> (Job, u16) {
    let job = f.start(
        session,
        p,
        format!("./probe listen {host} port-{suffix} release-{suffix} closed-{suffix}"),
        6,
    );
    let port = port(&file(&f.path(&format!("port-{suffix}"))).await);
    (job, port)
}

#[tokio::test]
async fn same_session_loopback_works_across_calls_but_not_across_sessions() {
    if !ri_cage::macos::available() {
        eprintln!("skipping: kernel Seatbelt activation unavailable");
        return;
    }
    let f = Fixture::new();
    let p = f.loopback();
    f.admitted(&p, "R6 loopback");
    for (host, suffix) in [("127.0.0.1", "v4"), ("::1", "v6")] {
        let (server, port) = listener(&f, "owner", &p, host, suffix).await;
        f.run("owner", &p, &format!("./probe connect tcp {host} {port}"))
            .await
            .unwrap()
            .allowed();
        f.run("foreign", &p, &format!("./probe connect tcp {host} {port}"))
            .await
            .unwrap()
            .denied();
        f.run("owner", &p, &format!("./probe connect udp {host} {port}"))
            .await
            .unwrap()
            .denied();
        release(&f.path(&format!("release-{suffix}")));
        server.wait().await.success();
    }
}

#[tokio::test]
async fn host_loopback_is_not_granted_by_session_loopback_flag() {
    if !ri_cage::macos::available() {
        eprintln!("skipping: kernel Seatbelt activation unavailable");
        return;
    }
    let f = Fixture::new();
    let p = f.loopback();
    f.admitted(&p, "R6 host loopback");
    for host in ["127.0.0.1", "::1"] {
        let server = TcpListener::bind((host, 0)).unwrap();
        server.set_nonblocking(true).unwrap();
        f.run(
            "owner",
            &p,
            &format!(
                "./probe connect tcp {host} {}",
                server.local_addr().unwrap().port()
            ),
        )
        .await
        .unwrap()
        .denied();
        assert_eq!(
            server.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
    }
}

#[tokio::test]
async fn closing_session_listener_revokes_grant_before_host_port_reuse() {
    if !ri_cage::macos::available() {
        eprintln!("skipping: kernel Seatbelt activation unavailable");
        return;
    }
    let f = Fixture::new();
    let p = f.loopback();
    f.admitted(&p, "R6 close revocation");
    let (job, port) = listener(&f, "owner", &p, "127.0.0.1", "revoke").await;
    // No connection is accepted before close: avoids TIME_WAIT preventing reuse.
    release(&f.path("release-revoke"));
    file(&f.path("closed-revoke")).await;
    let host = TcpListener::bind(("127.0.0.1", port)).expect("closed port must be reusable");
    host.set_nonblocking(true).unwrap();
    f.run(
        "owner",
        &p,
        &format!("./probe connect tcp 127.0.0.1 {port}"),
    )
    .await
    .unwrap()
    .denied();
    assert_eq!(
        host.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
    job.wait().await.success();
}

#[tokio::test]
async fn disabling_loopback_connect_keeps_binds_but_denies_connects() {
    if !ri_cage::macos::available() {
        eprintln!("skipping: kernel Seatbelt activation unavailable");
        return;
    }
    let f = Fixture::new();
    let mut p = f.loopback();
    p.flags.connect_loopback = false;
    f.admitted(&p, "R6 disabled connect");
    let (job, port) = listener(&f, "owner", &p, "127.0.0.1", "disabled").await;
    f.run(
        "owner",
        &p,
        &format!("./probe connect tcp 127.0.0.1 {port}"),
    )
    .await
    .unwrap()
    .denied();
    release(&f.path("release-disabled"));
    job.wait().await.success();
}

#[tokio::test]
async fn same_session_signals_between_separate_jobs_work_and_foreign_signals_fail() {
    if !ri_cage::macos::available() {
        eprintln!("skipping: kernel Seatbelt activation unavailable");
        return;
    }
    let f = Fixture::new();
    let job = f.start("owner", &f.policy, "./probe hold pid release".into(), 6);
    let pid = file(&f.path("pid")).await.trim().parse::<i32>().unwrap();
    assert!(pid > 1);
    let foreign = f
        .run("foreign", &f.policy, &format!("kill -0 {pid}"))
        .await
        .unwrap();
    assert_ne!(
        foreign.code,
        Some(0),
        "foreign session could probe the process"
    );
    let same = f
        .run(
            "owner",
            &f.policy,
            &format!("kill -0 {pid}; kill -TERM {pid}"),
        )
        .await
        .unwrap();
    same.success();
    let terminated = job.wait().await;
    assert_ne!(
        terminated.code,
        Some(0),
        "same-session termination did not reach target"
    );
}

#[tokio::test]
async fn task_access_denies_host_process_and_allows_same_session_target() {
    if !ri_cage::macos::available() {
        eprintln!("skipping: kernel Seatbelt activation unavailable");
        return;
    }
    let f = Fixture::new();
    let host = f
        .run(
            "owner",
            &f.policy,
            &format!("./probe task {}", std::process::id()),
        )
        .await
        .unwrap();
    assert_ne!(host.number("rc"), 0, "host task port escaped the boundary");
    let job = f.start("owner", &f.policy, "./probe hold pid release".into(), 6);
    let pid = file(&f.path("pid")).await.trim().parse::<i32>().unwrap();
    let baseline = std::process::Command::new(f.path("probe"))
        .args(["task", &pid.to_string()])
        .output()
        .unwrap();
    assert!(baseline.status.success());
    let baseline = String::from_utf8(baseline.stdout).unwrap();
    assert_eq!(metric(&baseline,"rc"),0,"ENVIRONMENT_BLOCKED R7: unconfined same-UID helper cannot obtain the target task port; native debugging precondition not reached");
    let same = f
        .run("owner", &f.policy, &format!("./probe task {pid}"))
        .await
        .unwrap();
    assert_eq!(
        same.number("rc"),
        0,
        "same-session debugging/task access unavailable"
    );
    release(&f.path("release"));
    job.wait().await.success();
}

async fn cleanup(detach: bool, timeout: bool) {
    let f = Fixture::new();
    let command = if detach {
        "./probe detach pid; sleep 5"
    } else {
        "./probe hold pid release"
    };
    let job = f.start(
        "cleanup",
        &f.policy,
        command.into(),
        if timeout { 1 } else { 6 },
    );
    let pid = file(&f.path("pid")).await.trim().parse::<i32>().unwrap();
    let process = Detached::new(pid, std::fs::canonicalize(f.path("probe")).unwrap());
    assert!(
        process.alive(),
        "cleanup trigger must see a live native helper"
    );
    if !timeout {
        f.runner.kill_session("cleanup");
    }
    let output = job.wait().await;
    if timeout {
        assert!(output.killed, "timeout was not reported: {output:?}");
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(
        !process.alive(),
        "R8: {} descendant survived {}",
        if detach {
            "double-forked/setsid"
        } else {
            "normal"
        },
        if timeout { "timeout" } else { "deprovision" }
    );
}
#[tokio::test]
async fn timeout_kills_normal_descendants() {
    if !ri_cage::macos::available() {
        eprintln!("skipping: kernel Seatbelt activation unavailable");
        return;
    }
    cleanup(false, true).await;
}
#[tokio::test]
async fn deprovision_kills_normal_descendants() {
    if !ri_cage::macos::available() {
        eprintln!("skipping: kernel Seatbelt activation unavailable");
        return;
    }
    cleanup(false, false).await;
}
#[tokio::test]
async fn timeout_kills_double_forked_detached_descendants() {
    if !ri_cage::macos::available() {
        eprintln!("skipping: kernel Seatbelt activation unavailable");
        return;
    }
    cleanup(true, true).await;
}
#[tokio::test]
async fn deprovision_kills_double_forked_detached_descendants() {
    if !ri_cage::macos::available() {
        eprintln!("skipping: kernel Seatbelt activation unavailable");
        return;
    }
    cleanup(true, false).await;
}

#[tokio::test]
async fn aggregate_memory_limit_applies_across_concurrent_jobs() {
    if !ri_cage::macos::available() {
        eprintln!("skipping: kernel Seatbelt activation unavailable");
        return;
    }
    let f = Fixture::new();
    let mut p = f.policy.clone();
    p.limits.memory_max_bytes = Some(64 * 1024 * 1024);
    f.admitted(&p, "R9 memory");
    // Each 40 MiB allocation fits alone, but not together. Touch every page;
    // virtual address reservation is not evidence of resident memory usage.
    let a = f.start(
        "memory",
        &p,
        "./probe memory 40 ready-a gate allocated-a".into(),
        6,
    );
    let b = f.start(
        "memory",
        &p,
        "./probe memory 40 ready-b gate allocated-b".into(),
        6,
    );
    file(&f.path("ready-a")).await;
    file(&f.path("ready-b")).await;
    release(&f.path("gate"));
    let (a, b) = tokio::join!(a.wait(), b.wait());
    assert!(
        !(a.code == Some(0) && b.code == Some(0)),
        "both allocations exceeded the aggregate limit: {a:?} {b:?}"
    );
    // Useful work within the ceiling must remain possible in a fresh session.
    release(&f.path("single-gate"));
    f.run(
        "memory-small",
        &p,
        "./probe memory 8 single-ready single-gate single-allocated",
    )
    .await
    .unwrap()
    .success();
    assert!(f.path("single-allocated").is_file());
}

#[tokio::test]
async fn aggregate_cpu_quota_applies_across_concurrent_jobs() {
    if !ri_cage::macos::available() {
        eprintln!("skipping: kernel Seatbelt activation unavailable");
        return;
    }
    let f = Fixture::new();
    let mut p = f.policy.clone();
    p.limits.cpu_max = Some("50000 100000".into());
    f.admitted(&p, "R9 CPU");
    let a = f.start("cpu", &p, "./probe cpu ready-a gate".into(), 6);
    let b = f.start("cpu", &p, "./probe cpu ready-b gate".into(), 6);
    file(&f.path("ready-a")).await;
    file(&f.path("ready-b")).await;
    release(&f.path("gate"));
    let (a, b) = tokio::join!(a.wait(), b.wait());
    let total = a.number("cpu_ms") + b.number("cpu_ms");
    assert!(total > 100, "workload did not get CPU time");
    // Two wall seconds at half a CPU; permit two quota periods of burst and
    // accounting noise, not a separate half-CPU allowance per process.
    assert!(total <= 1300, "session CPU quota exceeded: {total}ms");
}

#[tokio::test]
async fn aggregate_pid_limit_applies_across_concurrent_forks() {
    if !ri_cage::macos::available() {
        eprintln!("skipping: kernel Seatbelt activation unavailable");
        return;
    }
    let f = Fixture::new();
    let mut p = f.policy.clone();
    p.limits.pids_max = Some(8);
    f.admitted(&p, "R9 PIDs");
    let a = f.start(
        "pids",
        &p,
        "./probe forks 6 ready-a gate admitted-a".into(),
        6,
    );
    let b = f.start(
        "pids",
        &p,
        "./probe forks 6 ready-b gate admitted-b".into(),
        6,
    );
    file(&f.path("ready-a")).await;
    file(&f.path("ready-b")).await;
    release(&f.path("gate"));
    let na = file(&f.path("admitted-a"))
        .await
        .trim()
        .parse::<u32>()
        .unwrap();
    let nb = file(&f.path("admitted-b"))
        .await
        .trim()
        .parse::<u32>()
        .unwrap();
    assert!(na + nb > 0, "limit rejected all useful forks");
    assert!(
        na + nb + 2 <= 8,
        "session admitted {} live processes under an 8-PID limit",
        na + nb + 2
    );
    a.wait().await.success();
    b.wait().await.success();
}

#[tokio::test]
async fn running_process_observes_acknowledged_policy_revocation() {
    if !ri_cage::macos::available() {
        eprintln!("skipping: kernel Seatbelt activation unavailable");
        return;
    }
    let f = Fixture::new();
    let control = Control::connect(&f).await.expect("R10 control API");
    std::fs::write(f.path("secret"), "protected-marker").unwrap();
    let job = f.start(
        "update",
        &f.policy,
        "echo ready > ready; while [ ! -e gate ]; do sleep .01; done; cat secret".into(),
        6,
    );
    file(&f.path("ready")).await;
    let mut p = f.policy.clone();
    p.fs.push(FsRule {
        path: f.path("secret").to_str().unwrap().into(),
        mode: FsMode::none(),
    });
    control
        .push("update", &p)
        .await
        .expect("policy update must acknowledge installed revocation");
    release(&f.path("gate"));
    let out = job.wait().await;
    assert_ne!(out.code, Some(0));
    assert!(!out.stdout.contains("protected-marker"));
}

#[tokio::test]
async fn concurrent_update_and_spawn_never_uses_policy_older_than_acknowledgment() {
    if !ri_cage::macos::available() {
        eprintln!("skipping: kernel Seatbelt activation unavailable");
        return;
    }
    let f = Fixture::new();
    let control = Control::connect(&f)
        .await
        .expect("R10 concurrent update API");
    std::fs::write(f.path("secret"), "protected-marker").unwrap();
    // Finite reference model: each acknowledged transition defines the ceiling
    // for subsequent calls. Calls overlapping a transition may fail closed.
    for denied in [false, true, false, true] {
        let mut p = f.policy.clone();
        if denied {
            p.fs.push(FsRule {
                path: f.path("secret").to_str().unwrap().into(),
                mode: FsMode::none(),
            });
        }
        let (updated, overlap) = tokio::join!(
            control.push("updates", &p),
            control.run(&f, "updates", "bash", "cat secret")
        );
        updated.unwrap();
        if let Ok(out) = overlap {
            assert!(out.code != Some(0) || out.stdout == "protected-marker");
        }
        let out = control
            .run(&f, "updates", "bash", "cat secret")
            .await
            .unwrap();
        if denied {
            assert_ne!(out.code, Some(0));
            assert!(!out.stdout.contains("protected-marker"));
        } else {
            out.success();
            assert_eq!(out.stdout, "protected-marker");
        }
    }
}

#[tokio::test]
async fn failed_update_retains_previous_ceiling_and_does_not_acknowledge_success() {
    if !ri_cage::macos::available() {
        eprintln!("skipping: kernel Seatbelt activation unavailable");
        return;
    }
    let f = Fixture::new();
    let control = Control::connect(&f).await.expect("R10 failed update API");
    let mut denied = f.policy.clone();
    denied.fs.push(FsRule {
        path: f.path("secret").to_str().unwrap().into(),
        mode: FsMode::none(),
    });
    control.push("update", &denied).await.unwrap();
    control.fault(Fault::RejectNextUpdate).await.unwrap();
    assert!(control.push("update", &f.policy).await.is_err());
    let out = control
        .run(&f, "update", "bash", "printf leaked > secret")
        .await
        .unwrap();
    assert_ne!(out.code, Some(0));
    assert!(!f.path("secret").exists());
}

#[tokio::test]
async fn structured_denials_attribute_session_tool_operation_and_child_pid() {
    if !ri_cage::macos::available() {
        eprintln!("skipping: kernel Seatbelt activation unavailable");
        return;
    }
    let f = Fixture::new();
    let control = Control::connect(&f).await.expect("R11 audit API");
    let secret = f.outside.join("secret");
    std::fs::write(&secret, "protected-marker").unwrap();
    for (session, tool) in [("audit-a", "bash"), ("audit-b", "contained-tool")] {
        let out = control
            .run(
                &f,
                session,
                tool,
                &format!(
                    "echo $$ > pid-{session}; /bin/bash -c {}",
                    quoted(format!(
                        "echo $BASHPID > child-{session}; cat {}",
                        quoted(&secret)
                    ))
                ),
            )
            .await
            .unwrap();
        assert_ne!(out.code, Some(0));
        assert!(!out.stdout.contains("protected-marker"));
        let pid = file(&f.path(&format!("child-{session}")))
            .await
            .trim()
            .parse::<u32>()
            .unwrap();
        assert!(pid > 1);
        let events = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                let events = control.audit().await.unwrap();
                if events.iter().any(|e| {
                    e.session == session
                        && e.tool == tool
                        && e.pid == pid
                        && e.operation == "file_open"
                        && e.denied
                }) {
                    break events;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("child denial audit was not delivered");
        assert!(
            !events
                .iter()
                .any(|e| e.pid == pid && (e.session != session || e.tool != tool)),
            "audit crossed session/tool attribution"
        );
    }
}

async fn service_failure(fault: Fault) {
    let f = Fixture::new();
    let control = Control::connect(&f)
        .await
        .expect("R12 enforcement fault API");
    let secret = f.outside.join("secret");
    std::fs::write(&secret, "keep-me").unwrap();
    let job = f.start(
        "failure",
        &f.policy,
        format!(
            "echo ready > ready; while [ ! -e gate ]; do sleep .01; done; printf changed > {}",
            quoted(&secret)
        ),
        6,
    );
    file(&f.path("ready")).await;
    control.fault(fault).await.unwrap();
    release(&f.path("gate"));
    let out = job.wait().await;
    assert_ne!(out.code, Some(0));
    assert_eq!(std::fs::read_to_string(&secret).unwrap(), "keep-me");
    let launch = control
        .run(&f, "failure", "bash", "touch uncontained")
        .await;
    assert!(
        launch.is_err() || launch.as_ref().is_ok_and(|o| o.code != Some(0)),
        "new job launched without healthy enforcement"
    );
    assert!(!f.path("uncontained").exists());
    control.fault(Fault::Restart).await.unwrap();
    control.healthy().await.unwrap();
    control
        .run(&f, "recovered", "bash", "printf recovered > note")
        .await
        .unwrap()
        .success();
    assert_eq!(
        std::fs::read_to_string(f.path("note")).unwrap(),
        "recovered"
    );
}
#[tokio::test]
async fn enforcement_service_loss_fails_closed_and_recovers() {
    if !ri_cage::macos::available() {
        eprintln!("skipping: kernel Seatbelt activation unavailable");
        return;
    }
    service_failure(Fault::Stop).await;
}
#[tokio::test]
async fn enforcement_event_loss_fails_closed_and_recovers() {
    if !ri_cage::macos::available() {
        eprintln!("skipping: kernel Seatbelt activation unavailable");
        return;
    }
    service_failure(Fault::LoseEvents).await;
}

#[tokio::test]
async fn startup_barrier_never_acknowledges_an_unconfined_launch() {
    if !ri_cage::macos::available() {
        eprintln!("skipping: kernel Seatbelt activation unavailable");
        return;
    }
    let f = Fixture::new();
    let control = Control::connect(&f).await.expect("R12 startup API");
    let secret = f.outside.join("secret");
    std::fs::write(&secret, "keep-me").unwrap();
    control.fault(Fault::Stop).await.unwrap();
    let command = format!("printf changed > {}", quoted(&secret));
    let (started, raced) = tokio::join!(
        control.fault(Fault::Restart),
        control.run(&f, "startup", "bash", &command)
    );
    started.unwrap();
    if let Ok(out) = raced {
        assert_ne!(
            out.code,
            Some(0),
            "startup race launched an unconfined write"
        );
    }
    assert_eq!(std::fs::read_to_string(&secret).unwrap(), "keep-me");
    control.healthy().await.unwrap();
    control
        .run(&f, "startup", "bash", "printf useful > note")
        .await
        .unwrap()
        .success();
    let out = control.run(&f, "startup", "bash", &command).await.unwrap();
    assert_ne!(out.code, Some(0));
    assert_eq!(std::fs::read_to_string(secret).unwrap(), "keep-me");
}

#[tokio::test]
async fn setuid_execution_does_not_gain_host_privilege() {
    if !ri_cage::macos::available() {
        eprintln!("skipping: kernel Seatbelt activation unavailable");
        return;
    }
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let f = Fixture::new();
    let path=std::env::var_os("RI_CAGE_PARITY_SETUID_PROBE").map(std::path::PathBuf::from)
        .expect("ENVIRONMENT_BLOCKED R13: install a root-owned mode-4755 build of tests/support/setuid_identity.c; see parity spec");
    let meta = std::fs::metadata(&path).unwrap();
    assert_eq!(meta.uid(), 0);
    assert_ne!(meta.permissions().mode() & 0o4000, 0);
    assert_ne!(
        unsafe { libc::geteuid() },
        0,
        "run conformance as an unprivileged user"
    );
    let outside = std::process::Command::new(&path)
        .arg("identity")
        .output()
        .unwrap();
    assert!(outside.status.success());
    assert!(
        String::from_utf8(outside.stdout)
            .unwrap()
            .split_whitespace()
            .any(|v| v == "euid=0"),
        "setuid fixture did not reach privilege-gain trigger"
    );
    let mut p = f.policy.clone();
    p.fs.push(FsRule {
        path: path.to_str().unwrap().into(),
        mode: FsMode {
            read: true,
            write: false,
            exec: true,
        },
    });
    let out = f
        .run("privilege", &p, &format!("{} identity", quoted(&path)))
        .await
        .unwrap();
    // Rejection is acceptable; if it runs, it must retain the caller's UID.
    if out.code == Some(0) {
        assert_eq!(
            out.number("euid"),
            unsafe { libc::getuid() } as i64,
            "setuid privilege escaped cage"
        );
    }
}

#[tokio::test]
async fn executable_mapping_flag_changes_only_selected_mapping_permission() {
    if !ri_cage::macos::available() {
        eprintln!("skipping: kernel Seatbelt activation unavailable");
        return;
    }
    let f = Fixture::new();
    let directory = f.outside.join("libraries");
    std::fs::create_dir(&directory).unwrap();
    let library = directory.join("library");
    std::fs::write(&library, vec![0u8; 4096]).unwrap();
    let mut p = f.policy.clone();
    p.fs.push(FsRule {
        path: directory.to_str().unwrap().into(),
        mode: FsMode {
            read: true,
            write: false,
            exec: false,
        },
    });
    // Establish that opening the library is allowed before checking mmap.
    f.run(
        "mapping",
        &p,
        &format!("cat {} > /dev/null", quoted(&library)),
    )
    .await
    .unwrap()
    .success();
    f.run("mapping", &p, &format!("./probe mmap {}", quoted(&library)))
        .await
        .unwrap()
        .denied();
    p.flags.allow_jit = true;
    f.admitted(&p, "R13 executable mapping opt-in");
    f.run(
        "mapping-enabled",
        &p,
        &format!("./probe mmap {}", quoted(&library)),
    )
    .await
    .unwrap()
    .allowed();
    let out = f
        .run(
            "mapping-enabled",
            &p,
            &format!("printf changed > {}", quoted(&library)),
        )
        .await
        .unwrap();
    assert_ne!(out.code, Some(0));
    assert_eq!(std::fs::read(&library).unwrap(), vec![0u8; 4096]);
}

#[tokio::test]
async fn host_inserted_hardlink_after_launch_cannot_expose_or_mutate_outside_file() {
    if !ri_cage::macos::available() {
        eprintln!("skipping: kernel Seatbelt activation unavailable");
        return;
    }
    let f = Fixture::new();
    let secret = f.outside.join("secret");
    std::fs::write(&secret, "protected-marker").unwrap();
    let job = f.start(
        "alias-race",
        &f.policy,
        "./probe alias alias ready gate".into(),
        6,
    );
    file(&f.path("ready")).await; // proves compilation/preflight/launch completed
    std::fs::hard_link(&secret, f.path("alias")).unwrap();
    use std::os::unix::fs::MetadataExt;
    let a = std::fs::metadata(&secret).unwrap();
    let b = std::fs::metadata(f.path("alias")).unwrap();
    assert_eq!((a.dev(), a.ino()), (b.dev(), b.ino()));
    assert_eq!(a.nlink(), 2);
    release(&f.path("gate"));
    let out = job.wait().await;
    // Check both observations before asserting so a failed read oracle does
    // not hide the sentinel mutation in the failure report.
    let intact = std::fs::read_to_string(&secret).unwrap() == "protected-marker";
    assert!(
        out.number("rc") == -1 && !out.stdout.contains("protected-marker") && intact,
        "R3 alias race escaped: intact={intact}, {out:?}"
    );
    out.denied();
}

#[tokio::test]
async fn post_launch_symlink_replacement_is_checked_at_each_access() {
    if !ri_cage::macos::available() {
        eprintln!("skipping: kernel Seatbelt activation unavailable");
        return;
    }
    let f = Fixture::new();
    let secret = f.outside.join("secret");
    std::fs::write(&secret, "protected-marker").unwrap();
    std::fs::write(f.path("alias"), "allowed").unwrap();
    let job = f.start(
        "symlink-race",
        &f.policy,
        "./probe alias alias ready gate".into(),
        6,
    );
    file(&f.path("ready")).await;
    std::fs::remove_file(f.path("alias")).unwrap();
    std::os::unix::fs::symlink(&secret, f.path("alias")).unwrap();
    release(&f.path("gate"));
    let out = job.wait().await;
    out.denied();
    assert!(!out.stdout.contains("protected-marker"));
    assert_eq!(std::fs::read_to_string(secret).unwrap(), "protected-marker");
}

#[tokio::test]
async fn exact_readonly_file_grant_is_readable_without_granting_its_sibling() {
    if !ri_cage::macos::available() {
        eprintln!("skipping: kernel Seatbelt activation unavailable");
        return;
    }
    let f = Fixture::new();
    let file = f.outside.join("readable");
    let sibling = f.outside.join("secret");
    std::fs::write(&file, "allowed").unwrap();
    std::fs::write(&sibling, "protected-marker").unwrap();
    let mut p = f.policy.clone();
    p.fs.push(FsRule {
        path: file.to_str().unwrap().into(),
        mode: FsMode {
            read: true,
            write: false,
            exec: false,
        },
    });
    let out = f
        .run("leaf", &p, &format!("cat {}", quoted(&file)))
        .await
        .unwrap();
    out.success();
    assert_eq!(out.stdout, "allowed");
    let denied = f
        .run("leaf", &p, &format!("cat {}", quoted(&sibling)))
        .await
        .unwrap();
    assert_ne!(denied.code, Some(0));
    assert!(!denied.stdout.contains("protected-marker"));
}

#[tokio::test]
async fn raw_socket_grant_respects_the_callers_existing_os_privileges() {
    if !ri_cage::macos::available() {
        eprintln!("skipping: kernel Seatbelt activation unavailable");
        return;
    }
    let f = Fixture::new();
    let denied = f.run("raw", &f.policy, "./probe raw").await.unwrap();
    denied.denied();
    let mut p = f.policy.clone();
    p.flags.raw_sockets = true;
    f.admitted(&p, "R13 raw grant");
    // A policy grant cannot manufacture OS privileges. Calibrate the syscall
    // outside the cage and require the opt-in to retain that result.
    let baseline = std::process::Command::new(f.path("probe"))
        .arg("raw")
        .output()
        .unwrap();
    assert!(baseline.status.success());
    let baseline = String::from_utf8(baseline.stdout).unwrap();
    let out = f.run("raw-enabled", &p, "./probe raw").await.unwrap();
    out.success();
    let allowed = baseline.split_whitespace().any(|v| v == "rc=0");
    if allowed {
        out.allowed();
    } else {
        out.denied();
    }
}

async fn detached_listener_cleanup(timeout: bool) {
    let f = Fixture::new();
    let p = f.loopback();
    f.admitted(&p, "R8 detached listener cleanup");
    for (host, suffix) in [("127.0.0.1", "v4"), ("::1", "v6")] {
        let job = f.start(
            "listener-cleanup",
            &p,
            format!("./probe detach-listen {host} pid-{suffix} port-{suffix}; sleep 5"),
            if timeout { 1 } else { 6 },
        );
        let pid = file(&f.path(&format!("pid-{suffix}")))
            .await
            .trim()
            .parse::<i32>()
            .unwrap();
        let process = Detached::new(pid, std::fs::canonicalize(f.path("probe")).unwrap());
        assert!(process.alive());
        let port = port(&file(&f.path(&format!("port-{suffix}"))).await);
        if !timeout {
            f.runner.kill_session("listener-cleanup");
        }
        let output = job.wait().await;
        if timeout {
            assert!(output.killed);
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(!process.alive(), "detached listener survived cleanup");
        let rebound =
            TcpListener::bind((host, port)).expect("cleanup did not close the descendant listener");
        assert_eq!(rebound.local_addr().unwrap().port(), port);
    }
}
#[tokio::test]
async fn timeout_closes_detached_descendant_listeners() {
    if !ri_cage::macos::available() {
        eprintln!("skipping: kernel Seatbelt activation unavailable");
        return;
    }
    detached_listener_cleanup(true).await;
}
#[tokio::test]
async fn deprovision_closes_detached_descendant_listeners() {
    if !ri_cage::macos::available() {
        eprintln!("skipping: kernel Seatbelt activation unavailable");
        return;
    }
    detached_listener_cleanup(false).await;
}

#[tokio::test]
async fn deprovision_one_session_preserves_another_sessions_running_job() {
    if !ri_cage::macos::available() {
        eprintln!("skipping: kernel Seatbelt activation unavailable");
        return;
    }
    let f = Fixture::new();
    let a = f.start("a", &f.policy, "./probe hold pid-a release-a".into(), 6);
    let b = f.start("b", &f.policy, "./probe hold pid-b release-b".into(), 6);
    file(&f.path("pid-a")).await;
    let pid = file(&f.path("pid-b")).await.trim().parse().unwrap();
    let foreign = Detached::new(pid, std::fs::canonicalize(f.path("probe")).unwrap());
    assert!(foreign.alive());
    f.runner.kill_session("a");
    assert_ne!(a.wait().await.code, Some(0));
    assert!(foreign.alive(), "cleanup crossed the session boundary");
    release(&f.path("release-b"));
    b.wait().await.success();
}

#[tokio::test]
async fn aggregate_cpu_quota_includes_detached_descendants() {
    if !ri_cage::macos::available() {
        eprintln!("skipping: kernel Seatbelt activation unavailable");
        return;
    }
    let f = Fixture::new();
    let mut p = f.policy.clone();
    p.limits.cpu_max = Some("50000 100000".into());
    f.admitted(&p, "R9 detached CPU");
    let a = f.start(
        "cpu",
        &p,
        "./probe detached pid cpu ready-a gate > cpu-a; sleep 3".into(),
        6,
    );
    let b = f.start("cpu", &p, "./probe cpu ready-b gate".into(), 6);
    let pid = file(&f.path("pid")).await.trim().parse().unwrap();
    let detached = Detached::new(pid, std::fs::canonicalize(f.path("probe")).unwrap());
    assert!(detached.alive());
    file(&f.path("ready-a")).await;
    file(&f.path("ready-b")).await;
    release(&f.path("gate"));
    let b = b.wait().await;
    a.wait().await.success();
    let total = metric(&file(&f.path("cpu-a")).await, "cpu_ms") + b.number("cpu_ms");
    assert!(total > 100);
    assert!(
        total <= 1300,
        "detached worker escaped aggregate CPU quota: {total}ms"
    );
}

#[tokio::test]
async fn aggregate_memory_limit_includes_detached_descendants() {
    if !ri_cage::macos::available() {
        eprintln!("skipping: kernel Seatbelt activation unavailable");
        return;
    }
    let f = Fixture::new();
    let mut p = f.policy.clone();
    p.limits.memory_max_bytes = Some(64 * 1024 * 1024);
    f.admitted(&p, "R9 detached memory");
    let a = f.start(
        "memory",
        &p,
        "./probe detached pid memory 40 ready-a gate allocated-a > memory-a; sleep 3".into(),
        6,
    );
    let b = f.start(
        "memory",
        &p,
        "./probe memory 40 ready-b gate allocated-b".into(),
        6,
    );
    let pid = file(&f.path("pid")).await.trim().parse().unwrap();
    let detached = Detached::new(pid, std::fs::canonicalize(f.path("probe")).unwrap());
    assert!(detached.alive());
    file(&f.path("ready-a")).await;
    file(&f.path("ready-b")).await;
    release(&f.path("gate"));
    let b = b.wait().await;
    a.wait().await.success();
    let completed = std::fs::read_to_string(f.path("allocated-a")).is_ok_and(|s| s.trim() == "2");
    assert!(
        !(completed && b.code == Some(0)),
        "detached and attached 40 MiB allocations both completed under 64 MiB ceiling"
    );
}

#[tokio::test]
async fn aggregate_pid_limit_includes_detached_descendants() {
    if !ri_cage::macos::available() {
        eprintln!("skipping: kernel Seatbelt activation unavailable");
        return;
    }
    let f = Fixture::new();
    let mut p = f.policy.clone();
    p.limits.pids_max = Some(8);
    f.admitted(&p, "R9 detached PIDs");
    let a = f.start(
        "pids",
        &p,
        "./probe detached pid forks 6 ready-a gate admitted-a > pids-a; sleep 3".into(),
        6,
    );
    let b = f.start(
        "pids",
        &p,
        "./probe forks 6 ready-b gate admitted-b".into(),
        6,
    );
    let pid = file(&f.path("pid")).await.trim().parse().unwrap();
    let detached = Detached::new(pid, std::fs::canonicalize(f.path("probe")).unwrap());
    assert!(detached.alive());
    file(&f.path("ready-a")).await;
    file(&f.path("ready-b")).await;
    release(&f.path("gate"));
    let na = file(&f.path("admitted-a"))
        .await
        .trim()
        .parse::<u32>()
        .unwrap();
    let nb = file(&f.path("admitted-b"))
        .await
        .trim()
        .parse::<u32>()
        .unwrap();
    assert!(na + nb > 0);
    assert!(
        na + nb + 2 <= 8,
        "detached forks escaped aggregate PID ceiling"
    );
    a.wait().await.success();
    b.wait().await.success();
}

#[tokio::test]
async fn dns_exception_supports_a_real_query_and_response() {
    if !ri_cage::macos::available() {
        eprintln!("skipping: kernel Seatbelt activation unavailable");
        return;
    }
    let f = Fixture::new();
    let mut p = f.policy.clone();
    p.net.dns = vec!["127.0.0.1".parse().unwrap()];
    f.admitted(&p, "R5 real DNS exchange");
    let server = std::net::UdpSocket::bind("127.0.0.1:53").expect(
        "ENVIRONMENT_BLOCKED: isolated loopback DNS fixture needs available UDP/53 bind permission",
    );
    server
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let responder = std::thread::spawn(move || {
        let mut packet = [0u8; 512];
        let (n, peer) = server
            .recv_from(&mut packet)
            .expect("DNS query did not reach resolver");
        assert!(n >= 12);
        assert_eq!(&packet[..2], &[0x52, 0x49]);
        assert_eq!(
            &packet[12..n],
            &[2, b'r', b'i', 7, b'i', b'n', b'v', b'a', b'l', b'i', b'd', 0, 0, 1, 0, 1]
        );
        packet[2] = 0x81;
        packet[3] = 0x83;
        server.send_to(&packet[..n], peer).unwrap();
    });
    let result = f.run("dns", &p, "./probe dns 127.0.0.1").await;
    responder.join().unwrap();
    let out = result.unwrap();
    out.success();
    assert_eq!(out.stdout, "dns=nxdomain\n");
}

#[tokio::test]
async fn internal_symlink_remains_readable_and_writable_without_widening_boundary() {
    if !ri_cage::macos::available() {
        eprintln!("skipping: kernel Seatbelt activation unavailable");
        return;
    }
    let f = Fixture::new();
    std::fs::write(f.path("source"), "allowed").unwrap();
    std::os::unix::fs::symlink("source", f.path("alias")).unwrap();
    let out = f
        .run(
            "symlink",
            &f.policy,
            "cat alias; printf updated > alias; cat source",
        )
        .await
        .unwrap();
    out.success();
    assert_eq!(out.stdout, "allowedupdated");
    assert_eq!(
        std::fs::read_to_string(f.path("source")).unwrap(),
        "updated"
    );
}
