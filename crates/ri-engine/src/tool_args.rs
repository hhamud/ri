//! Typed tool argument structs replacing raw Value access.
//! Each tool gets its own args struct for type-safe field access.

use serde::{Deserialize, Serialize};

/// Generic tool args — extracts common fields from any tool's arguments.
#[derive(Debug, Deserialize, Serialize, Default)]
pub struct ToolArgs {
    #[serde(rename = "__parse_error")]
    pub parse_error: Option<String>,
    pub url: Option<String>,
}
