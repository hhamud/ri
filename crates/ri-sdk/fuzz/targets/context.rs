use ri_sdk::context::{count_history_tokens, ContextConfig, TokenEstimator};
use ri_sdk::session::ChatMessageWrapper;

struct ByteCount;
impl TokenEstimator for ByteCount {
    fn count_tokens(&self, text: &str) -> usize {
        text.len()
    }
}

pub fn context(data: &[u8]) {
    if data.is_empty() {
        return;
    }
    let n = data.len() % 64;
    let mut history: Vec<ChatMessageWrapper> = Vec::with_capacity(n);
    let mut offset = 0usize;
    const ROLES: [ri_sdk::session::MessageRole; 4] = [
        ri_sdk::session::MessageRole::User,
        ri_sdk::session::MessageRole::Assistant,
        ri_sdk::session::MessageRole::System,
        ri_sdk::session::MessageRole::Tool,
    ];
    for i in 0..n {
        let len = ((data[i % data.len()] as usize) % 24).min(data.len().saturating_sub(offset));
        let content = String::from_utf8_lossy(&data[offset..offset + len]).into_owned();
        offset = (offset + len) % data.len();
        let role = ROLES[data[i % data.len()] as usize % ROLES.len()];
        history.push(ChatMessageWrapper::new(role, Some(content)));
    }
    // Accounting must never panic and must scale with the history it sees.
    let estimator = ByteCount;
    let cost = count_history_tokens(&estimator, &history);
    let tiny = ContextConfig::with_context_window(64);
    let huge = ContextConfig::with_context_window(usize::MAX);
    let _ = tiny.input_budget(0);
    let _ = tiny.utilization(cost);
    let _ = huge.utilization(cost);
    let _ = huge.input_budget(4096);
}
