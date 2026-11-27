//! Kernel trace-event records include an eight-byte common header.
//! Field offsets are checked against tracefs by the daemon before attachment.

#[repr(C)]
pub struct ForkEvent {
    pub common: [u8; 8],
    pub parent_comm: [u8; 16],
    pub parent_pid: u32,
    pub child_comm: [u8; 16],
    pub child_pid: u32,
}

#[repr(C)]
pub struct ExitEvent {
    pub common: [u8; 8],
    pub comm: [u8; 16],
    pub pid: u32,
    pub priority: i32,
}

#[repr(C)]
pub struct InetStateEvent {
    pub common: [u8; 8],
    pub socket: u64,
    pub old_state: i32,
    pub new_state: i32,
    pub source_port: u16,
    pub dest_port: u16,
    pub family: u16,
    pub protocol: u16,
    pub source_v4: [u8; 4],
    pub dest_v4: [u8; 4],
    pub source_v6: [u8; 16],
    pub dest_v6: [u8; 16],
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::mem::offset_of;

    #[test]
    fn kernel_records_distinguish_pid_from_comm_and_common_header() {
        // Independent tracefs fixture: common_pid=11, parent_pid=22,
        // child_pid=33. Command bytes deliberately resemble another PID.
        let mut record = [0u8; 48];
        record[4..8].copy_from_slice(&11u32.to_ne_bytes());
        record[24..28].copy_from_slice(&22u32.to_ne_bytes());
        record[36..40].copy_from_slice(&99u32.to_ne_bytes());
        record[44..48].copy_from_slice(&33u32.to_ne_bytes());
        let at = offset_of!(ForkEvent, child_pid);
        assert_eq!(
            u32::from_ne_bytes(record[at..at + 4].try_into().unwrap()),
            33
        );
        let mut exit = [0u8; 32];
        exit[16..20].copy_from_slice(&99u32.to_ne_bytes());
        exit[24..28].copy_from_slice(&33u32.to_ne_bytes());
        let at = offset_of!(ExitEvent, pid);
        assert_eq!(u32::from_ne_bytes(exit[at..at + 4].try_into().unwrap()), 33);
    }

    #[test]
    fn tcp_listener_record_matches_tracefs() {
        assert_eq!(offset_of!(InetStateEvent, socket), 8);
        assert_eq!(offset_of!(InetStateEvent, new_state), 20);
        assert_eq!(offset_of!(InetStateEvent, source_port), 24);
        assert_eq!(offset_of!(InetStateEvent, family), 28);
        assert_eq!(offset_of!(InetStateEvent, source_v4), 32);
        assert_eq!(offset_of!(InetStateEvent, source_v6), 40);
    }
}
