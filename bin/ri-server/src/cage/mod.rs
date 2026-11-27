//! ri-cage integration: the only containment method.
//!
//! Tool commands run natively on the gateway through ripd inside an
//! eBPF-enforced session cgroup. The cage is provisioned lazily per engine
//! session; the policy is derived from a template plus the session
//! workspace directory, and can be narrowed/widened with explicit policy
//! edits (§11b of the plan). If the cage is unreachable, tool execution
//! fails closed — there is no fallback to another backend.

mod audit_tail;
pub(crate) mod client;
pub mod command_policy;
pub(crate) mod gh;
mod policy;
mod session;
pub mod undo;
pub(crate) mod worker;

#[cfg(test)]
mod fuzz;
#[cfg(test)]
pub(crate) mod mock;
#[cfg(test)]
mod session_tests;

pub use audit_tail::start_audit_tail;
pub use client::cage_available;
pub use policy::{
    credential_guard_denied_paths, normalize_policy_settings, normalize_session_access_policy,
    policy_toml, split_paths, validate_policy_rule_budget, CageConfig,
};
pub use session::CageCoordinator;
pub use undo::{default_undo_store_dir, UndoTracker};
