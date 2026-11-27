//! Zero-copy `rkyv` wire ABI shared between `ri-cage-worker`, `ri-cage`, and `ri-server`.

pub mod worker;

pub const CONTROL_SOCKET_ENV: &str = "RI_CAGE_SOCKET";
