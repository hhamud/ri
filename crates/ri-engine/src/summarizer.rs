//! Summary writing seam used by context compaction.

use anyhow::Result;

/// Writes a cumulative summary of folded conversation slices.
#[async_trait::async_trait]
pub trait SliceSummarizer: Send + Sync {
    /// Fold `transcript` into `previous`, returning the new cumulative summary.
    async fn summarize(&self, previous: Option<&str>, transcript: &str) -> Result<String>;
}
