use anyhow::Result;

#[async_trait::async_trait]
pub trait SliceSummarizer: Send + Sync {
    async fn summarize(&self, previous: Option<&str>, transcript: &str) -> Result<String>;
}
