mod app;
mod core;

pub use app::*;
pub use core::*;

pub fn method_schemas() -> Vec<MethodSchema> {
    let mut schemas = core::method_schemas();
    schemas.extend(app_method_schemas());
    schemas
}
