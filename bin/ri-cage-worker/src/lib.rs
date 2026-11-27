//! Persistent in-cage file & search worker (`ri-cage-worker`).
//!
//! Runs inside the session's OS kernel sandbox (macOS Seatbelt or Linux eBPF
//! `ripd` cgroup) and services multiplexed length-prefixed `rkyv` RPC calls
//! over stdin/stdout.

pub mod cache;
pub mod ops;
pub mod search_index;
pub use ri_cage_abi::worker as protocol;
