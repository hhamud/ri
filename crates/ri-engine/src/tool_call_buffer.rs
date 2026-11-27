//! Tool call buffer — replaces raw serde_json::Value accumulation.
//! Tracks in-progress tool calls during LLM streaming.

#[derive(Debug, Clone)]
pub struct ToolCallBuffer {
    pub id: String,
    pub fn_name: String,
    pub fn_args: String,
}

impl ToolCallBuffer {
    pub fn new() -> Self {
        Self {
            id: String::new(),
            fn_name: String::new(),
            fn_args: String::new(),
        }
    }
}

/// Provider indices address at most this many calls per response. Sparse indices
/// are accepted within this bound for providers that interleave call fragments.
impl Default for ToolCallBuffer {
    fn default() -> Self {
        Self::new()
    }
}

pub const MAX_TOOL_CALLS: usize = 128;
/// Aggregate tool metadata and arguments retained per response (8 MiB).
pub const MAX_TOOL_BYTES: usize = 8 * 1024 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum ToolStreamError {
    #[error("tool call index {0} exceeds the per-response limit of {MAX_TOOL_CALLS}")]
    IndexOutOfRange(u64),
    #[error("tool call data exceeds the per-response limit of {MAX_TOOL_BYTES} bytes")]
    DataTooLarge,
}

#[derive(Debug, Clone, Copy)]
pub struct ToolCallIndex(usize);

impl ToolCallIndex {
    pub fn parse(raw: u64) -> Result<Self, ToolStreamError> {
        let index = usize::try_from(raw).map_err(|_| ToolStreamError::IndexOutOfRange(raw))?;
        if index >= MAX_TOOL_CALLS {
            return Err(ToolStreamError::IndexOutOfRange(raw));
        }
        Ok(Self(index))
    }

    pub fn get(self) -> usize {
        self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn indices_are_validated_before_allocation() {
        assert_eq!(ToolCallIndex::parse(127).unwrap().get(), 127);
        for raw in [128, u64::MAX] {
            assert!(
                matches!(ToolCallIndex::parse(raw), Err(ToolStreamError::IndexOutOfRange(n)) if n == raw)
            );
        }
    }
}
