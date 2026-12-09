pub fn is_public_v4(a: u32) -> bool {
    !(a == 0
        || a == u32::MAX
        || (a >> 24) == 0x0A
        || (a >> 24) == 0x7F
        || (a >> 16) == 0xA9FE
        || (a >> 20) == 0xAC1
        || (a >> 16) == 0xC0A8
        || (a & 0xFFC0_0000) == 0x6440_0000
        || (a >> 24) >= 0xE0)
}

pub fn is_public_v6_bytes(a: [u8; 16]) -> bool {
    if a[0..10] == [0u8; 10][..] && a[10] == 0xFF && a[11] == 0xFF {
        return is_public_v4(u32::from_be_bytes(a[12..16].try_into().unwrap()));
    }
    let hi = u64::from_be_bytes(a[0..8].try_into().unwrap());
    let lo = u64::from_be_bytes(a[8..16].try_into().unwrap());
    if hi == 0 && lo == 0 {
        return false;
    }
    if hi == 0 && lo == 1 {
        return false;
    }
    let first = (hi >> 56) as u8;
    if first == 0xFF {
        return false;
    }
    if first & 0xFE == 0xFC {
        return false;
    }
    if first & 0xC0 == 0x80 {
        return false;
    }
    first & 0xE0 == 0x20
}

pub fn prefix_match(cand: [u8; 16], rule_addr: [u8; 16], plen: u8) -> bool {
    if plen == 0 {
        return true;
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

pub fn v4_mapped(a: u32) -> [u8; 16] {
    let mut out = [0u8; 16];
    out[10] = 0xFF;
    out[11] = 0xFF;
    out[12..16].copy_from_slice(&a.to_be_bytes());
    out
}

pub fn is_resolved_socket(path: &[u8]) -> bool {
    const RESOLVED: &[u8] = b"/run/systemd/resolve/io.systemd.Resolve";
    path.starts_with(RESOLVED) && path.get(RESOLVED.len()).map(|b| *b == 0).unwrap_or(true)
}

pub fn net_decision(mode: u8, addr_is_public: bool, allowlist_hit: bool) -> bool {
    match mode {
        3 => true,
        0 => allowlist_hit,
        1 => addr_is_public || allowlist_hit,
        _ => allowlist_hit,
    }
}

pub fn is_loopback(addr: [u8; 16]) -> bool {
    if addr[..10] == [0u8; 10] && addr[10..12] == [0xff, 0xff] {
        return addr[12] == 127;
    }
    addr[..15] == [0u8; 15] && addr[15] == 1
}

pub fn is_route_probe(family: i32, kind: i32, protocol: i32) -> bool {
    family == 16 && protocol == 0 && matches!(kind & 0xf, 2 | 3)
}
