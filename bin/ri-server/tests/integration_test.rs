//! Integration tests for ri-server
//!
//! These tests require a running server instance or mock services.

/// Test that we can create a tool registry with built-in tools
#[test]
fn test_tool_registry_setup() {
    use ri_server::extensions::default_registry;

    // Create registry with all default extensions
    let registry = default_registry().expect("Failed to create registry");

    // Built-in surface is bash; availability requires the live ri cage
    // daemon (fails closed otherwise). On hosts without ripd, the registry
    // may be empty.
    if ri_server::cage::cage_available() {
        assert!(
            registry.count() > 0,
            "registry should have tools when cage is available"
        );
        assert!(
            registry.has("bash"),
            "bash must be registered when cage is available"
        );
    }
}

/// Test protocol message serialization
#[test]
fn test_protocol_messages() {
    use ri_sdk::protocol::{ClientMessage, ErrorCode, ServerMessage};

    // Test ClientMessage serialization
    let msg = ClientMessage::authenticate("test-token");
    let json = serde_json::to_string(&msg).expect("Failed to serialize");
    assert!(json.contains("authenticate"));

    // Test ServerMessage serialization
    let msg = ServerMessage::authenticated("session-123", "test-model");
    let json = serde_json::to_string(&msg).expect("Failed to serialize");
    assert!(json.contains("authenticated"));
    assert!(json.contains("session-123"));

    // Test error message
    let msg = ServerMessage::error(ErrorCode::InvalidMessage, "Test error");
    let json = serde_json::to_string(&msg).expect("Failed to serialize");
    assert!(json.contains("error"));
    assert!(json.contains("Test error"));
}

/// Test API client builder (without actual API call)
#[test]
fn test_api_client_builder() {
    use ri_sdk::api::ClientBuilder;

    // Keep this test construction-only to avoid platform TLS initialization issues.
    let _builder = ClientBuilder::new();
    let _builder = ClientBuilder::new()
        .with_api_key("test-key")
        .with_model("local-model")
        .with_base_url("http://127.0.0.1:1234/v1");
}
