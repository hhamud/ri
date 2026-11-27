//! Tests for Context Engineering feature

use ri_sdk::session::ChatMessageWrapper;

#[test]
fn test_chat_message_without_reasoning() {
    let msg = ChatMessageWrapper {
        role: ri_sdk::session::MessageRole::Assistant,
        content: Some("Hello".to_string()),
        tool_calls: None,
        tool_call_id: None,
        reasoning: None,
        tool_presentation: None,
        tool_success: None,
        content_blocks: None,
    };

    assert_eq!(msg.role, ri_sdk::session::MessageRole::Assistant);
    assert_eq!(msg.content, Some("Hello".to_string()));
    assert!(msg.reasoning.is_none());
}

#[test]
fn test_chat_message_with_reasoning() {
    let msg = ChatMessageWrapper {
        role: ri_sdk::session::MessageRole::Assistant,
        content: Some("Hello".to_string()),
        tool_calls: None,
        tool_call_id: None,
        reasoning: Some("I need to greet the user".to_string()),
        tool_presentation: None,
        tool_success: None,
        content_blocks: None,
    };

    assert_eq!(msg.reasoning, Some("I need to greet the user".to_string()));
}

#[test]
fn test_chat_message_user_factory() {
    let msg = ChatMessageWrapper::user("User message");

    assert_eq!(msg.role, ri_sdk::session::MessageRole::User);
    assert_eq!(msg.content, Some("User message".to_string()));
}

#[test]
fn test_chat_message_assistant_factory() {
    let msg = ChatMessageWrapper::assistant("Assistant message");

    assert_eq!(msg.role, ri_sdk::session::MessageRole::Assistant);
    assert_eq!(msg.content, Some("Assistant message".to_string()));
}

#[test]
fn test_chat_message_assistant_with_reasoning_factory() {
    let msg = ChatMessageWrapper::assistant_with_reasoning("Response", "Thinking process");

    assert_eq!(msg.role, ri_sdk::session::MessageRole::Assistant);
    assert_eq!(msg.content, Some("Response".to_string()));
    assert_eq!(msg.reasoning, Some("Thinking process".to_string()));
}

#[test]
fn test_chat_message_tool_factory() {
    let msg = ChatMessageWrapper::tool("call_123", "Tool result");

    assert_eq!(msg.role, ri_sdk::session::MessageRole::Tool);
    assert_eq!(msg.content, Some("Tool result".to_string()));
    assert_eq!(msg.tool_call_id, Some("call_123".to_string()));
}

#[test]
fn test_chat_message_with_tool_calls() {
    use ri_sdk::session::ToolCallWrapper;

    let calls = vec![ToolCallWrapper {
        id: "call_1".to_string(),
        name: "read".to_string(),
        arguments: "{\"path\": \"/tmp/test\"}".to_string(),
    }];

    let msg = ChatMessageWrapper::assistant("Using tools").with_tool_calls(calls);

    assert!(msg.tool_calls.is_some());
    assert_eq!(msg.tool_calls.as_ref().unwrap().len(), 1);
}
