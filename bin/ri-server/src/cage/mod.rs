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
