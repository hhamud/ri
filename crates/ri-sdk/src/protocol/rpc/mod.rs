//! Typed JSON-RPC method definitions and framing shared by server and client.

mod app;
mod core;

pub use app::*;
pub use core::*;

/// All supported methods, including the interactive application operations.
pub fn method_schemas() -> Vec<MethodSchema> {
    let mut schemas = core::method_schemas();
    schemas.extend(app_method_schemas());
    schemas
}
