//! Experimental Seatbelt backend. Opt-in via `macos-sandbox`; this is not eBPF.
//! Unsupported policies are rejected before any child process is launched.

mod profile;
pub use profile::{
    compile_guarded_host_profile, compile_profile, compile_profile_with_localhost,
    compile_worker_profile,
};

#[cfg(target_os = "macos")]
mod aliases;
#[cfg(target_os = "macos")]
mod runner;
#[cfg(target_os = "macos")]
pub use runner::{available, run, ManagedWorkerProcess, Runner};
