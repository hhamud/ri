//! Host-side target for ri-cage-ebpf.
//!
//! The eBPF programs themselves live in `src/main.rs` and build for the
//! `bpfel-unknown-none` target via aya-build. This lib compiles the
//! *pure* policy logic (`net.rs`) on the host so it can be unit-tested on
//! any platform (`cargo test -p ri-cage-ebpf`).

#![no_std]

pub mod net;
pub mod trace;

// ---------------------------------------------------------------- layout
//
// Map-value / event layouts must match the eBPF side byte for byte. The
// sizes are asserted at compile time in `main.rs`; the tests below verify
// the byte-level encoding the eBPF programs write into the audit ring
// buffer against this host-side struct.

pub const PATH_BUF: usize = 256;

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AuditEvent {
    pub hook: u32,
    pub pid: u32,
    pub cgroup_id: u64,
    pub denied: u8,
    pub path_len: u32,
    pub path: [u8; PATH_BUF],
}

/// Encode an event exactly like the eBPF `audit()` does: hook@0, pid@4,
/// cgroup_id@8, denied@16, path_len@20, path@24, little-endian.
pub fn encode_audit_event(hook: u32, pid: u32, cgid: u64, path: &[u8]) -> [u8; 280] {
    let mut buf = [0u8; 280];
    buf[0..4].copy_from_slice(&hook.to_le_bytes());
    buf[4..8].copy_from_slice(&pid.to_le_bytes());
    buf[8..16].copy_from_slice(&cgid.to_le_bytes());
    buf[16] = 1; // denied
    let n = path.len().min(PATH_BUF);
    buf[20..24].copy_from_slice(&(n as u32).to_le_bytes());
    buf[24..24 + n].copy_from_slice(&path[..n]);
    buf
}

#[cfg(test)]
extern crate std;

#[cfg(test)]
mod tests {
    use super::*;
    use std::vec::Vec;

    // ---------------------------------------------------------- net logic

    #[test]
    fn prefix_match_handles_v4_mapped_dns_rule_bytes() {
        use crate::net::{prefix_match, v4_mapped};
        // The exact bytes bpftool shows for the compiled dns rule:
        // addr = ::ffff:127.0.0.53, prefix 128.
        let rule_addr = [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xFF, 0xFF, 127, 0, 0, 53];
        let cand = v4_mapped(u32::from_be_bytes([127, 0, 0, 53]));
        assert!(prefix_match(cand, rule_addr, 128), "dns rule must match");
        // 127.0.0.1 must NOT match the 127.0.0.53 host rule.
        let other = v4_mapped(u32::from_be_bytes([127, 0, 0, 1]));
        assert!(!prefix_match(other, rule_addr, 128));
        // v4 /24 rule matches hosts in the prefix only.
        let net24 = [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xFF, 0xFF, 10, 0, 0, 0];
        assert!(prefix_match(
            v4_mapped(u32::from_be_bytes([10, 0, 0, 9])),
            net24,
            96 + 24
        ));
        assert!(!prefix_match(
            v4_mapped(u32::from_be_bytes([10, 0, 1, 9])),
            net24,
            96 + 24
        ));
    }

    #[test]
    fn resolved_socket_paths_are_recognized_and_everything_else_is_not() {
        use crate::net::is_resolved_socket;
        assert!(is_resolved_socket(
            b"/run/systemd/resolve/io.systemd.Resolve"
        ));
        assert!(is_resolved_socket(
            b"/run/systemd/resolve/io.systemd.Resolve\0"
        ));
        // Prefix-only matches with trailing junk must NOT pass.
        assert!(!is_resolved_socket(
            b"/run/systemd/resolve/io.systemd.ResolveX"
        ));
        assert!(!is_resolved_socket(
            b"/run/systemd/resolve/io.systemd.Resolv"
        ));
        // Host DBus / other /run sockets stay unreachable.
        assert!(!is_resolved_socket(b"/run/systemd/private"));
        assert!(!is_resolved_socket(b"/run/dbus/system_bus_socket"));
        assert!(!is_resolved_socket(b""));
        // Abstract sockets (leading NUL) fail closed.
        assert!(!is_resolved_socket(
            b"\0/run/systemd/resolve/io.systemd.Resolve"
        ));
    }

    #[test]
    fn ipv4_classification_table() {
        let publics: [u32; 6] = [
            0x0808_0808,   // 8.8.8.8
            0x0101_0101,   // 1.1.1.1
            0x0909_0909, // 9.9.9.9
            0x4100_0000,   // 65.0.0.0
            0x5DB8_D822,   // 93.184.216.34 (example.com)
            0xC000_0200,   // 192.0.2.0 is documentation... excluded below
        ];
        // 192.0.2.0/24 is documentation space; drop it from this list.
        let publics: Vec<u32> = publics.into_iter().filter(|a| *a != 0xC000_0200).collect();
        for a in publics {
            assert!(net::is_public_v4(a), "{a:#x} should be public");
        }
        let privates: [u32; 12] = [
            0x0000_0000,
            0xFFFF_FFFF,
            0x7F00_0001, // 127.0.0.1
            0x0A00_0001, // 10.0.0.1
            0xAC10_0001, // 172.16.0.1
            0xAC1F_FFFF, // 172.31.255.255
            0xC0A8_0001, // 192.168.0.1
            0xA9FE_0001, // 169.254.0.1
            0x6440_0001, // 100.64.0.1
            0x647F_FFFE, // 100.127.255.254
            0xE000_0001, // 224.0.0.1 multicast
            0xF000_0001, // 240.0.0.1 reserved
        ];
        for a in privates {
            assert!(!net::is_public_v4(a), "{a:#x} should NOT be public");
        }
        // boundary checks
        assert!(net::is_public_v4(0x0BFF_FFFF)); // 11.255.255.255 (just past 10/8)
        assert!(net::is_public_v4(0xAC0F_FFFF)); // 172.15.255.255 (just before 172.16/12)
        assert!(net::is_public_v4(0xC0A7_FFFF)); // 192.167.255.255 (just before 192.168/16)
    }

    #[test]
    fn ipv6_classification_table() {
        use std::net::Ipv6Addr;
        let publics = [
            "2606:4700:4700::1111", // cloudflare
            "2001:4860:4860::8888", // google dns
            "2a00:1450:4001::1",    // google
        ];
        for p in publics {
            let a: Ipv6Addr = p.parse().unwrap();
            assert!(net::is_public_v6_bytes(a.octets()), "{p} should be public");
        }
        let privates = ["::1", "::", "fe80::1", "fc00::1", "fd00::1", "ff02::1"];
        for p in privates {
            let a: Ipv6Addr = p.parse().unwrap();
            assert!(
                !net::is_public_v6_bytes(a.octets()),
                "{p} should NOT be public"
            );
        }
        // v4-mapped
        assert!(net::is_public_v6_bytes(net::v4_mapped(0x0808_0808)));
        assert!(!net::is_public_v6_bytes(net::v4_mapped(0x0A00_0001)));
    }

    #[test]
    fn prefix_match_against_reference_impl() {
        // Reference: straightforward u128 shift compare.
        fn reference(cand: [u8; 16], rule: [u8; 16], plen: u8) -> bool {
            if plen == 0 {
                return true;
            }
            let c = u128::from_be_bytes(cand);
            let r = u128::from_be_bytes(rule);
            (c >> (128 - plen as u32)) == (r >> (128 - plen as u32))
        }
        let mut seed = 0x1234_5678_9ABC_DEF0u64;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        for _ in 0..200_000 {
            let mut cand = [0u8; 16];
            cand[..8].copy_from_slice(&next().to_be_bytes());
            cand[8..].copy_from_slice(&next().to_be_bytes());
            let mut rule = [0u8; 16];
            rule[..8].copy_from_slice(&next().to_be_bytes());
            rule[8..].copy_from_slice(&next().to_be_bytes());
            let plen = (next() % 129) as u8;
            assert_eq!(
                net::prefix_match(cand, rule, plen),
                reference(cand, rule, plen),
                "plen={plen} cand={cand:x?} rule={rule:x?}"
            );
        }
        // Edge cases: plen 0 always matches; plen 128 = full equality.
        assert!(net::prefix_match([0; 16], [0xFF; 16], 0));
        assert!(net::prefix_match([0xAB; 16], [0xAB; 16], 128));
        assert!(!net::prefix_match([0xAB; 16], [0xAC; 16], 128));
        // v4-mapped with plen 96..=128 (the compiled v4 rule convention).
        let c = net::v4_mapped(0xC000_0234);
        let r = net::v4_mapped(0xC000_0234);
        assert!(net::prefix_match(c, r, 96)); // ::ffff:192.0.2/24's top 96 bits
        assert!(net::prefix_match(c, r, 128));
        assert!(!net::prefix_match(c, net::v4_mapped(0xC000_0235), 128));
    }

    #[test]
    fn v4_mapped_layout() {
        let m = net::v4_mapped(0xC000_0234);
        assert_eq!(&m[..10], &[0u8; 10]);
        assert_eq!(m[10], 0xFF);
        assert_eq!(m[11], 0xFF);
        assert_eq!(&m[12..16], &[192, 0, 2, 52]);
    }

    #[test]
    fn net_decision_truth_table() {
        // (mode, is_public, allowlisted) -> decision
        let cases = [
            (3u8, false, false, true), // allow-all
            (3, true, true, true),
            (0, false, false, false), // deny-all: only allowlist
            (0, false, true, true),
            (0, true, false, false),
            (0, true, true, true),
            (1, true, false, true), // public mode: public OR allowlist
            (1, false, false, false),
            (1, false, true, true),
            (1, true, true, true),
            (2, true, false, false), // allowlist: list only
            (2, false, true, true),
            (2, true, true, true),
            (2, false, false, false),
        ];
        for (mode, pub_, hit, want) in cases {
            assert_eq!(net::net_decision(mode, pub_, hit), want, "mode={mode}");
        }
    }

    // ------------------------------------------------- audit byte layout

    #[test]
    fn audit_event_layout_and_encoding() {
        assert_eq!(std::mem::size_of::<AuditEvent>(), 280);
        let path = b"/etc/shadow";
        let buf = encode_audit_event(7, 4242, 0xDEAD_BEEF, path);
        // SAFETY: buf is exactly size_of::<AuditEvent>() and repr(C).
        let ev: AuditEvent = unsafe { std::ptr::read_unaligned(buf.as_ptr().cast()) };
        assert_eq!(ev.hook, 7);
        assert_eq!(ev.pid, 4242);
        assert_eq!(ev.cgroup_id, 0xDEAD_BEEF);
        assert_eq!(ev.denied, 1);
        assert_eq!(ev.path_len, path.len() as u32);
        assert_eq!(&ev.path[..path.len()], path);
        // Truncation behavior matches the eBPF side.
        let long = [b'x'; 400];
        let buf = encode_audit_event(1, 1, 1, &long);
        let ev: AuditEvent = unsafe { std::ptr::read_unaligned(buf.as_ptr().cast()) };
        assert_eq!(ev.path_len as usize, PATH_BUF);
        assert_eq!(&ev.path, &long[..PATH_BUF]);
    }

    /// Seeded fuzz: the pure net-policy helpers must never panic on
    /// arbitrary inputs and must keep their decision contract.
    #[test]
    fn fuzz_net_helpers_arbitrary_inputs() {
        use crate::net::{is_public_v4, is_public_v6_bytes, net_decision, prefix_match, v4_mapped};
        struct Rng(u64);
        impl Rng {
            fn next(&mut self) -> u64 {
                let mut x = self.0;
                x ^= x >> 12;
                x ^= x << 25;
                x ^= x >> 27;
                self.0 = x;
                x.wrapping_mul(0x2545F4914F6CDD1D)
            }
        }
        let iters: u64 = std::env::var("RI_FUZZ_ITERS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(10_000);
        let mut rng = Rng(0x4E37_4E37);
        for _ in 0..iters {
            let a: u32 = rng.next() as u32;
            let cand: [u8; 16] = core::array::from_fn(|_| (rng.next() % 256) as u8);
            let rule: [u8; 16] = core::array::from_fn(|_| (rng.next() % 256) as u8);
            let plen: u8 = (rng.next() % 129) as u8;
            // No panics.
            let _ = is_public_v4(a);
            let _ = is_public_v6_bytes(cand);
            let _ = prefix_match(cand, rule, plen);
            let _ = v4_mapped(a);
            // Decision contract: allow-all always allows; deny-all needs a hit.
            assert!(net_decision(3, false, false));
            assert!(!net_decision(0, false, false));
            assert!(net_decision(0, false, true));
            assert!(net_decision(1, true, false));
            // prefix_match reflexivity: identical inputs at any plen match.
            assert!(prefix_match(cand, cand, plen));
            assert!(prefix_match(cand, cand, 0));
        }
    }
}

#[cfg(test)]
mod development_policy_tests {
    use crate::net::*;
    #[test]
    fn route_probes_do_not_enable_raw_ip_packet_or_other_netlink_sockets() {
        assert!(is_route_probe(16, 3, 0));
        assert!(is_route_probe(16, 3 | 0x80000, 0));
        assert!(!is_route_probe(2, 3, 0));
        assert!(!is_route_probe(17, 3, 0));
        assert!(!is_route_probe(16, 3, 9));
        assert!(!is_route_probe(16, 1, 0));
    }
    #[test]
    fn listener_grants_are_loopback_only() {
        assert!(is_loopback(v4_mapped(0x7f000001)));
        assert!(is_loopback(v4_mapped(0x7f000002)));
        let mut v6 = [0; 16];
        v6[15] = 1;
        assert!(is_loopback(v6));
        assert!(!is_loopback(v4_mapped(0x0a000001)));
        assert!(!is_loopback(v4_mapped(0x08080808)));
        assert!(!is_loopback([0; 16]));
    }
}
