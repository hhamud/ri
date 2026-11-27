use ri_sdk::protocol::{
    ClientMessage, HistoryEntry, ServerMessage, SessionSummaryData, TokenUsage, ToolOutput,
    TreeNode,
};
use ri_sdk::session::{ChatMessageWrapper, ToolCallWrapper};
use ri_sdk::tool::ToolPresentation;
use ri_sdk::content::ContentBlock;

pub fn protocol(data: &[u8]) {
    if let Ok(m) = serde_json::from_slice::<ClientMessage>(data) {
        if let Ok(s) = serde_json::to_string(&m) {
            let _ = serde_json::from_str::<ClientMessage>(&s);
        }
    }
    if let Ok(m) = serde_json::from_slice::<ServerMessage>(data) {
        if let Ok(s) = serde_json::to_string(&m) {
            let _ = serde_json::from_str::<ServerMessage>(&s);
        }
    }
    // Shared protocol payloads
    let _ = serde_json::from_slice::<HistoryEntry>(data);
    let _ = serde_json::from_slice::<Vec<HistoryEntry>>(data);
    let _ = serde_json::from_slice::<SessionSummaryData>(data);
    let _ = serde_json::from_slice::<TreeNode>(data);
    let _ = serde_json::from_slice::<TokenUsage>(data);
    let _ = serde_json::from_slice::<ToolOutput>(data);
    let _ = serde_json::from_slice::<ChatMessageWrapper>(data);
    let _ = serde_json::from_slice::<Vec<ChatMessageWrapper>>(data);
    let _ = serde_json::from_slice::<ToolCallWrapper>(data);
    let _ = serde_json::from_slice::<ToolPresentation>(data);
    let _ = serde_json::from_slice::<ContentBlock>(data);
    let _ = serde_json::from_slice::<Vec<ContentBlock>>(data);
}
