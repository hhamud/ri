//! ri-server - WebSocket server for ri agent
//!
//! this crate provides only the HTTP/WebSocket serving layer,
//! plus all extension implementations.

pub mod cage;
pub mod extensions;
pub mod runtime_config;
pub mod server;
pub mod usage_tracking;
pub mod workspaces;

pub use extensions::{default_extensions, default_registry, default_registry_with_cage};
pub use server::Server;
