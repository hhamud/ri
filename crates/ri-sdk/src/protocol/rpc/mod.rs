mod app;
mod core;
mod tasks;

pub use app::*;
pub use core::*;
pub use tasks::*;

pub fn method_schemas() -> Vec<MethodSchema> {
    let mut schemas = core::method_schemas();
    schemas.extend(app_method_schemas());
    schemas.extend(tasks::app_task_method_schemas());
    schemas
}
