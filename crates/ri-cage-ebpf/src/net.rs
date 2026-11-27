//! Pure network-policy helpers shared by the eBPF programs (`main.rs`) and
//! the host-side test target (`lib.rs`). no_std / core-only.

/// Classify an IPv4 destination (u32, network byte order) as publicly
/// reachable. Denies unspecified/broadcast, loopback, RFC1918, link-local
/// 169.254/16, CGNAT 100.64/10, multicast/reserved (224/4 and up).
pub fn is_public_v4(a: u32) -> bool {
    !(a == 0
        || a == u32::MAX
        || (a >> 24) == 0x0A // 10/8
        || (a >> 24) == 0x7F // 127/8
        || (a >> 16) == 0xA9FE // 169.254/16
        || (a >> 20) == 0xAC1 // 172.16/12
        || (a >> 16) == 0xC0A8 // 192.168/16
        || (a & 0xFFC0_0000) == 0x6440_0000 // 100.64/10
        || (a >> 24) >= 0xE0) // 224/4 and up (multicast/reserved)
}

/// Classify an IPv6 destination (16 network-order bytes) as publicly
/// reachable. v4-mapped addresses recurse into [`is_public_v4`].
pub fn is_public_v6_bytes(a: [u8; 16]) -> bool {
    // v4-mapped: recurse on the embedded IPv4 address
    if a[0..10] == [0u8; 10][..] && a[10] == 0xFF && a[11] == 0xFF {
        return is_public_v4(u32::from_be_bytes(a[12..16].try_into().unwrap()));
    }
    let hi = u64::from_be_bytes(a[0..8].try_into().unwrap());
    let lo = u64::from_be_bytes(a[8..16].try_into().unwrap());
    if hi == 0 && lo == 0 {
        return false; // ::
    }
    if hi == 0 && lo == 1 {
        return false; // ::1
    }
    let first = (hi >> 56) as u8;
    if first == 0xFF {
        return false; // ff00::/8 multicast
    }
    if first & 0xFE == 0xFC {
        return false; // fc00::/7 ULA
    }
    if first & 0xC0 == 0x80 {
        return false; // fe80::/10 link-local
    }
    // 2000::/3 global unicast: top 3 bits == 001
    first & 0xE0 == 0x20
}

/// 128-bit prefix match in u64 pairs (no u128 shifts — the BPF backend has
/// no 128-bit ALU). `cand` and `rule_addr` are IPv6 or v4-mapped addresses
/// in network byte order; `plen` is in 0..=128.
pub fn prefix_match(cand: [u8; 16], rule_addr: [u8; 16], plen: u8) -> bool {
    if plen == 0 {
        return true; // /0 matches everything (and avoids u64 >> 64)
    }
    let cand_hi = u64::from_be_bytes(cand[0..8].try_into().unwrap());
    let cand_lo = u64::from_be_bytes(cand[8..16].try_into().unwrap());
    let rule_hi = u64::from_be_bytes(rule_addr[0..8].try_into().unwrap());
    let rule_lo = u64::from_be_bytes(rule_addr[8..16].try_into().unwrap());
    if plen <= 64 {
        let shift = 64 - plen as u32;
        cand_hi >> shift == rule_hi >> shift
    } else {
        let shift = 128 - plen as u32;
        cand_hi == rule_hi && cand_lo >> shift == rule_lo >> shift
    }
}

/// Normalize a parsed IPv4 destination to 16 address bytes in v4-mapped
/// form (::ffff:a.b.c.d).
pub fn v4_mapped(a: u32) -> [u8; 16] {
    let mut out = [0u8; 16];
    out[10] = 0xFF;
    out[11] = 0xFF;
    out[12..16].copy_from_slice(&a.to_be_bytes());
    out
}

/// True when `path` is systemd-resolved's local control socket
/// (/run/systemd/resolve/io.systemd.Resolve). Glibc's nss-resolve module
/// talks to the resolver over this AF_UNIX socket; without it name
/// resolution fails on systemd-resolved gateways even when the UDP
/// resolver is allowlisted. Everything else on /run stays unreachable
/// (host DBus, ssh agents, ...) — fail closed.
pub fn is_resolved_socket(path: &[u8]) -> bool {
    const RESOLVED: &[u8] = b"/run/systemd/resolve/io.systemd.Resolve";
    path.starts_with(RESOLVED) && path.get(RESOLVED.len()).map(|b| *b == 0).unwrap_or(true)
}

/// The net-policy decision core: given the session's net mode and whether
/// the destination is publicly reachable and/or on the allowlist, decide
/// allow/deny. Map-independent, unit-testable.
pub fn net_decision(mode: u8, addr_is_public: bool, allowlist_hit: bool) -> bool {
    match mode {
        3 => true,                            // NET_ALLOW_ALL
        0 => allowlist_hit,                   // NET_DENY_ALL
        1 => addr_is_public || allowlist_hit, // NET_PUBLIC
        _ => allowlist_hit,                   // NET_ALLOWLIST (default)
    }
}

/// Only exact loopback addresses qualify for a session-owned listener grant.
pub fn is_loopback(addr: [u8; 16]) -> bool {
    if addr[..10] == [0u8; 10] && addr[10..12] == [0xff, 0xff] {
        return addr[12] == 127;
    }
    addr[..15] == [0u8; 15] && addr[15] == 1
}

/// Glibc needs NETLINK_ROUTE to discover local addresses for DNS ordering.
/// Routing mutations still require CAP_NET_ADMIN, which session processes lack.
pub fn is_route_probe(family: i32, kind: i32, protocol: i32) -> bool {
    family == 16 && protocol == 0 && matches!(kind & 0xf, 2 | 3)
}
