//! WebSocket integration tests

use ri_sdk::protocol::{
    ClientMessage, ServerMessage, TaskEventKind, TaskEventPayload, TaskSnapshotPayload,
    TaskSummaryPayload, TokenUsage,
};
use std::time::Duration;
use tokio::time::timeout;

/// Test WebSocket connection establishment
#[tokio::test]
async fn test_websocket_connection() {
    // This would connect to a test server in a real implementation
    // For now, we verify the message types are correct
    let auth_msg = ClientMessage::Authenticate {
        token: "test-token".to_string(),
    };

    // Serialize and deserialize
    let json = serde_json::to_string(&auth_msg).expect("Failed to serialize");
    let deserialized: ClientMessage = serde_json::from_str(&json).expect("Failed to deserialize");

    match deserialized {
        ClientMessage::Authenticate { token } => {
            assert_eq!(token, "test-token");
        }
        _ => panic!("Wrong message type"),
    }
}

/// Test message serialization round-trip
#[tokio::test]
async fn test_message_roundtrip() {
    let messages = vec![
        ClientMessage::Authenticate {
            token: "test".to_string(),
        },
        ClientMessage::Prompt {
            content: "Hello".to_string(),
            session_id: None,
            attachments: None,
            mode: Default::default(),
        },
        ClientMessage::AttachSession {
            session_id: Some("test-session".to_string()),
        },
        ClientMessage::GetSessions,
        ClientMessage::GetTree,
    ];

    for msg in messages {
        let json = serde_json::to_string(&msg).expect("Failed to serialize");
        let _: ClientMessage = serde_json::from_str(&json).expect("Failed to deserialize");
    }
}

/// Test server message serialization
#[tokio::test]
async fn test_server_message_roundtrip() {
    let messages = vec![
        ServerMessage::Authenticated {
            session_id: "test".to_string(),
            model: "test-model".to_string(),
            thinking_level: Some("high".to_string()),
            agent_id: Some("default".to_string()),
            history_replay_expected: true,
        },
        ServerMessage::MessageChunk {
            content: "Hello".to_string(),
            reasoning: Some("Thinking...".to_string()),
            session_id: "test".to_string(),
        },
        ServerMessage::MessageComplete {
            message_id: "msg-1".to_string(),
            session_id: "test".to_string(),
            usage: TokenUsage {
                prompt_tokens: 1,
                completion_tokens: 1,
                total_tokens: 2,
                cache_hit_tokens: 0,
                cache_miss_tokens: 0,
            },
        },
        ServerMessage::ProcessingStatus {
            active: true,
            queued: 2,
            session_id: "test".to_string(),
        },
        ServerMessage::InteractionComplete {
            usage: TokenUsage {
                prompt_tokens: 1,
                completion_tokens: 1,
                total_tokens: 2,
                cache_hit_tokens: 0,
                cache_miss_tokens: 0,
            },
            model: None,
            provider: None,
            session_id: None,
        },
        ServerMessage::InteractionInterrupted,
        ServerMessage::Error {
            code: ri_sdk::protocol::ErrorCode::InvalidMessage,
            message: "Test error".to_string(),
        },
        ServerMessage::TaskEvent {
            event: TaskEventPayload {
                task_id: "task-1".to_string(),
                parent_id: None,
                title: "Read files".to_string(),
                kind: TaskEventKind::Started,
                status: "in_progress".to_string(),
                progress_pct: Some(5),
                message: Some("Starting".to_string()),
                started_at: Some("2026-02-26T00:00:00Z".to_string()),
                updated_at: "2026-02-26T00:00:00Z".to_string(),
                finished_at: None,
                depth: 0,
                session_id: Some("session-1".to_string()),
            },
        },
        ServerMessage::TaskSnapshot {
            snapshot: TaskSnapshotPayload {
                session_id: Some("session-1".to_string()),
                tasks: vec![],
                summary: TaskSummaryPayload {
                    total: 0,
                    pending: 0,
                    in_progress: 0,
                    completed: 0,
                    failed: 0,
                },
            },
        },
    ];

    for msg in messages {
        let json = serde_json::to_string(&msg).expect("Failed to serialize");
        let _: ServerMessage = serde_json::from_str(&json).expect("Failed to deserialize");
    }
}

/// Test ping/pong handling
#[tokio::test]
async fn test_websocket_ping_pong() {
    // In a real test, this would verify WebSocket ping/pong frames
    // For unit testing, we verify the timeout mechanism works
    let result = timeout(Duration::from_millis(100), async {
        tokio::time::sleep(Duration::from_millis(50)).await;
        "completed"
    })
    .await;

    assert!(result.is_ok());
    assert_eq!(result.unwrap(), "completed");
}

/// Test reconnection logic
#[tokio::test]
async fn test_reconnection_config() {
    use ri_sdk::error::ReconnectConfig;

    let config = ReconnectConfig::default();
    assert_eq!(config.max_attempts, 5);

    let config = ReconnectConfig::new(3);
    assert_eq!(config.max_attempts, 3);

    let config = ReconnectConfig::disabled();
    assert_eq!(config.max_attempts, 0);
}

/// Test connection state transitions
#[tokio::test]
async fn test_connection_state() {
    use ri_sdk::error::ConnectionState;

    assert!(ConnectionState::Connected.is_connected());
    assert!(!ConnectionState::Disconnected.is_connected());
    assert!(ConnectionState::Connecting.is_connecting());
    assert!(ConnectionState::Reconnecting { attempt: 1 }.is_connecting());

    assert_eq!(ConnectionState::Connected.display(), "Connected");
    assert_eq!(ConnectionState::Connecting.display(), "Connecting...");
}

/// Test error handling in WebSocket context
#[tokio::test]
async fn test_websocket_error_handling() {
    use ri_sdk::error::format_api_key_error;

    let error_msg = format_api_key_error(Some("test"));
    assert!(error_msg.contains("local-only LM Studio"));
    assert!(error_msg.contains("No API key"));
    assert!(error_msg.contains("Source: test"));
}
