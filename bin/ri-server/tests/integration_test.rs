#[test]
fn test_tool_registry_setup() {
    use ri_server::extensions::default_registry;

    let registry = default_registry().expect("Failed to create registry");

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

#[test]
fn test_protocol_messages() {
    use ri_sdk::protocol::{ClientMessage, ErrorCode, ServerMessage};

    let msg = ClientMessage::authenticate("test-token");
    let json = serde_json::to_string(&msg).expect("Failed to serialize");
    assert!(json.contains("authenticate"));

    let msg = ServerMessage::authenticated("session-123", "test-model");
    let json = serde_json::to_string(&msg).expect("Failed to serialize");
    assert!(json.contains("authenticated"));
    assert!(json.contains("session-123"));

    let msg = ServerMessage::error(ErrorCode::InvalidMessage, "Test error");
    let json = serde_json::to_string(&msg).expect("Failed to serialize");
    assert!(json.contains("error"));
    assert!(json.contains("Test error"));
}

#[test]
fn test_api_client_builder() {
    use ri_sdk::api::ClientBuilder;

    let _builder = ClientBuilder::new();
    let _builder = ClientBuilder::new()
        .with_api_key("test-key")
        .with_model("local-model")
        .with_base_url("http://127.0.0.1:1234/v1");
}
