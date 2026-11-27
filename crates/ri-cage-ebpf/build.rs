//! Select the setattr hook ABI from the kernel we actually build for.
use std::collections::HashMap;

#[derive(Debug, thiserror::Error)]
enum BuildError {
    #[error("truncated BTF integer")]
    TruncatedInteger,
    #[error("unsupported BTF magic/endianness")]
    UnsupportedMagic,
    #[error("BTF offset overflow")]
    OffsetOverflow,
    #[error("BTF length overflow")]
    LengthOverflow,
    #[error("truncated BTF strings")]
    TruncatedStrings,
    #[error("truncated BTF types")]
    TruncatedTypes,
    #[error("unsupported BTF kind {0}")]
    UnsupportedKind(u32),
    #[error("invalid BTF name offset")]
    InvalidNameOffset,
    #[error("unterminated BTF name")]
    UnterminatedName,
    #[error("BTF record overflow")]
    RecordOverflow,
    #[error("truncated BTF record")]
    TruncatedRecord,
    #[error("missing function prototype `{0}`")]
    MissingPrototype(String),
}

fn main() {
    println!("cargo:rustc-check-cfg=cfg(cage_setattr_idmap)");
    println!("cargo:rerun-if-env-changed=RI_CAGE_KERNEL_BTF");
    if std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() != Ok("bpf") {
        return;
    }
    let path =
        std::env::var("RI_CAGE_KERNEL_BTF").unwrap_or_else(|_| "/sys/kernel/btf/vmlinux".into());
    println!("cargo:rerun-if-changed={path}");
    let data = std::fs::read(&path).expect("target kernel BTF is required to build ri-cage eBPF");
    match hook_arg_count(&data, "bpf_lsm_inode_setattr").expect("read inode_setattr BTF prototype")
    {
        2 => {}                                              // dentry, attr (e.g. Ubuntu 6.8)
        3 => println!("cargo:rustc-cfg=cage_setattr_idmap"), // idmap, dentry, attr
        count => panic!("unsupported inode_setattr argument count: {count}"),
    }
}

fn hook_arg_count(data: &[u8], name: &str) -> Result<usize, BuildError> {
    let u32_at = |offset: usize| -> Result<u32, BuildError> {
        let bytes = data
            .get(offset..offset + 4)
            .ok_or_else(|| BuildError::TruncatedInteger)?;
        Ok(u32::from_le_bytes(bytes.try_into().unwrap()))
    };
    if data.get(..2) != Some(&[0x9f, 0xeb]) {
        return Err(BuildError::UnsupportedMagic);
    }
    let header = u32_at(4)? as usize;
    let types_start = header
        .checked_add(u32_at(8)? as usize)
        .ok_or_else(|| BuildError::OffsetOverflow)?;
    let types_end = types_start
        .checked_add(u32_at(12)? as usize)
        .ok_or_else(|| BuildError::LengthOverflow)?;
    let strings_start = header
        .checked_add(u32_at(16)? as usize)
        .ok_or_else(|| BuildError::OffsetOverflow)?;
    let strings_end = strings_start
        .checked_add(u32_at(20)? as usize)
        .ok_or_else(|| BuildError::LengthOverflow)?;
    let strings = data
        .get(strings_start..strings_end)
        .ok_or_else(|| BuildError::TruncatedStrings)?;
    if types_end > data.len() {
        return Err(BuildError::TruncatedTypes);
    }
    let mut protos = HashMap::new();
    let mut function = None;
    let mut id = 1u32;
    let mut at = types_start;
    while at < types_end {
        let name_offset = u32_at(at)? as usize;
        let info = u32_at(at + 4)?;
        let type_id = u32_at(at + 8)?;
        let kind = (info >> 24) & 0x1f;
        let len = (info & 0xffff) as usize;
        let extra = match kind {
            1 | 14 | 17 => 4,
            3 => 12,
            4 | 5 | 15 | 19 => 12 * len,
            6 | 13 => 8 * len,
            2 | 7 | 8 | 9 | 10 | 11 | 12 | 16 | 18 => 0,
            _ => return Err(BuildError::UnsupportedKind(kind)),
        };
        if kind == 13 {
            protos.insert(id, len);
        }
        if kind == 12 {
            let raw = strings
                .get(name_offset..)
                .ok_or_else(|| BuildError::InvalidNameOffset)?;
            let end = raw
                .iter()
                .position(|b| *b == 0)
                .ok_or_else(|| BuildError::UnterminatedName)?;
            if &raw[..end] == name.as_bytes() {
                function = Some(type_id);
            }
        }
        at = at
            .checked_add(12 + extra)
            .ok_or_else(|| BuildError::RecordOverflow)?;
        if at > types_end {
            return Err(BuildError::TruncatedRecord);
        }
        id += 1;
    }
    function
        .and_then(|id| protos.get(&id).copied())
        .ok_or_else(|| BuildError::MissingPrototype(name.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture(args: u32) -> Vec<u8> {
        let mut types = Vec::new();
        for n in [0, 1 << 24, 4, 0, 0, (13 << 24) | args, 1] {
            types.extend_from_slice(&n.to_le_bytes());
        }
        for _ in 0..args {
            types.extend_from_slice(&0u32.to_le_bytes());
            types.extend_from_slice(&1u32.to_le_bytes());
        }
        for n in [1u32, 12 << 24, 2] {
            types.extend_from_slice(&n.to_le_bytes());
        }
        let strings = b"\0bpf_lsm_inode_setattr\0";
        let mut data = vec![0x9f, 0xeb, 1, 0];
        for n in [
            24u32,
            0,
            types.len() as u32,
            types.len() as u32,
            strings.len() as u32,
        ] {
            data.extend_from_slice(&n.to_le_bytes());
        }
        data.extend(types);
        data.extend_from_slice(strings);
        data
    }
    #[test]
    fn distinguishes_old_and_idmapped_prototypes_and_rejects_bad_data() {
        for count in [2, 3] {
            assert_eq!(
                hook_arg_count(&fixture(count), "bpf_lsm_inode_setattr").unwrap(),
                count as usize
            );
        }
        assert!(hook_arg_count(&fixture(2), "missing").is_err());
        assert!(hook_arg_count(&fixture(2)[..30], "bpf_lsm_inode_setattr").is_err());
    }
}
