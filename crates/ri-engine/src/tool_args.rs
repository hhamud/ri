use serde::{Deserialize, Serialize};

#[derive(Debug, Deserialize, Serialize, Default)]
pub struct ToolArgs {
    #[serde(rename = "__parse_error")]
    pub parse_error: Option<String>,
    pub url: Option<String>,
}
