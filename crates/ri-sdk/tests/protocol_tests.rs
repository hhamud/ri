use ri_sdk::protocol::{
    ClientMessage, ErrorCode, PromptMode, ServerMessage, WorkspaceFileActionPayload,
    WorkspaceFileData,
};

mod properties {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #[test]
        fn prompt_roundtrip_preserves_all_fields(
            content in any::<String>(),
            session_id in proptest::option::of(any::<String>()),
            follow_up in any::<bool>(),
            files in proptest::option::of(proptest::collection::vec((any::<String>(), any::<String>()), 0..8)),
        ) {
            let mode = if follow_up { PromptMode::FollowUp } else { PromptMode::Steer };
            let attachments: Option<Vec<_>> = files.map(|files| files.into_iter().map(|(name, path)| ri_sdk::protocol::AttachmentSpec { name, path }).collect());
            let message = ClientMessage::Prompt {
                content: content.clone(),
                session_id: session_id.clone(),
                attachments: attachments.clone(),
                mode: mode.clone(),
            };
            let value = serde_json::to_value(message).unwrap();
            prop_assert_eq!(&value["type"], &serde_json::to_value("prompt").unwrap());
            let ClientMessage::Prompt {
                content: actual,
                session_id: actual_session,
                attachments: actual_files,
                mode: actual_mode,
            } = serde_json::from_value(value).unwrap() else {
                return Err(TestCaseError::fail("wrong prompt operation"));
            };
            prop_assert_eq!(actual, content);
            prop_assert_eq!(actual_session, session_id);
            prop_assert_eq!(actual_files, attachments);
            prop_assert_eq!(actual_mode, mode);
        }

        #[test]
        fn interrupt_session_roundtrip_preserves_target(session_id in any::<String>()) {
            let value = serde_json::to_value(ClientMessage::InterruptSession { session_id: session_id.clone() }).unwrap();
            prop_assert_eq!(&value["type"], &serde_json::to_value("interrupt_session").unwrap());
            let ClientMessage::InterruptSession { session_id: actual } = serde_json::from_value(value).unwrap() else {
                return Err(TestCaseError::fail("wrong interrupt_session operation"));
            };
            prop_assert_eq!(actual, session_id);
        }

        #[test]
        fn history_batch_roundtrip_preserves_optional_session(session_id in proptest::option::of(any::<String>())) {
            let msg = ServerMessage::HistoryBatch { session_id: session_id.clone(), entries: vec![] };
            let value = serde_json::to_value(msg).unwrap();
            prop_assert_eq!(&value["type"], &serde_json::to_value("history_batch").unwrap());
            let ServerMessage::HistoryBatch { session_id: actual, entries } = serde_json::from_value(value).unwrap() else {
                return Err(TestCaseError::fail("wrong history_batch event"));
            };
            prop_assert_eq!(actual, session_id);
            prop_assert!(entries.is_empty());
        }

        #[test]
        fn authenticate_roundtrip_preserves_token(token in any::<String>()) {
            let value = serde_json::to_value(ClientMessage::Authenticate { token: token.clone() }).unwrap();
            prop_assert_eq!(&value["type"], &serde_json::to_value("authenticate").unwrap());
            let ClientMessage::Authenticate { token: actual } = serde_json::from_value(value).unwrap() else {
                return Err(TestCaseError::fail("wrong authenticate operation"));
            };
            prop_assert_eq!(actual, token);
        }

        #[test]
        fn authenticated_roundtrip_preserves_session_configuration(
            session_id in any::<String>(), model in any::<String>(),
            thinking_level in proptest::option::of(any::<String>()), agent_id in proptest::option::of(any::<String>()),
            history_replay_expected in any::<bool>(),
        ) {
            let msg = ServerMessage::Authenticated { session_id: session_id.clone(), model: model.clone(), thinking_level: thinking_level.clone(), agent_id: agent_id.clone(), history_replay_expected };
            let value = serde_json::to_value(msg).unwrap();
            prop_assert_eq!(&value["type"], &serde_json::to_value("authenticated").unwrap());
            let ServerMessage::Authenticated { session_id: actual_session, model: actual_model, thinking_level: actual_thinking, agent_id: actual_agent, history_replay_expected: actual_replay } = serde_json::from_value(value).unwrap() else {
                return Err(TestCaseError::fail("wrong authenticated event"));
            };
            prop_assert_eq!(actual_session, session_id);
            prop_assert_eq!(actual_model, model);
            prop_assert_eq!(actual_thinking, thinking_level);
            prop_assert_eq!(actual_agent, agent_id);
            prop_assert_eq!(actual_replay, history_replay_expected);
        }

        #[test]
        fn notices_and_errors_keep_distinct_tags_and_preserve_text(text in any::<String>()) {
            let notice = serde_json::to_value(ServerMessage::notice(&text)).unwrap();
            let error = serde_json::to_value(ServerMessage::error(ErrorCode::SessionNotFound, &text)).unwrap();
            prop_assert_eq!(&notice["type"], &serde_json::to_value("notice").unwrap());
            prop_assert_eq!(&error["type"], &serde_json::to_value("error").unwrap());
            let ServerMessage::Notice { message } = serde_json::from_value(notice).unwrap() else {
                return Err(TestCaseError::fail("wrong notice event"));
            };
            prop_assert_eq!(&message, &text);
            let ServerMessage::Error { code, message } = serde_json::from_value(error).unwrap() else {
                return Err(TestCaseError::fail("wrong error event"));
            };
            prop_assert_eq!(code, ErrorCode::SessionNotFound);
            prop_assert_eq!(message, text);
        }

        #[test]
        fn chunks_preserve_session_text_and_optional_reasoning(
            session in any::<String>(), text in any::<String>(), reasoning in proptest::option::of(any::<String>()),
        ) {
            let value = serde_json::to_value(ServerMessage::MessageChunk { content: text.clone(), reasoning: reasoning.clone(), session_id: session.clone() }).unwrap();
            prop_assert_eq!(&value["type"], &serde_json::to_value("message_chunk").unwrap());
            let ServerMessage::MessageChunk { content, reasoning: actual_reasoning, session_id } = serde_json::from_value(value).unwrap() else {
                return Err(TestCaseError::fail("wrong chunk event"));
            };
            prop_assert_eq!(content, text);
            prop_assert_eq!(actual_reasoning, reasoning);
            prop_assert_eq!(session_id, session);
        }

        #[test]
        fn omitted_reasoning_defaults_to_none(session in any::<String>(), text in any::<String>()) {
            let value = format!(r#"{{"type":"message_chunk","payload":{{"session_id":{},"content":{}}}}}"#,
                serde_json::to_string(&session).unwrap(), serde_json::to_string(&text).unwrap());
            let ServerMessage::MessageChunk { content, reasoning, session_id } = serde_json::from_str(&value).unwrap() else {
                return Err(TestCaseError::fail("wrong chunk event"));
            };
            prop_assert_eq!(content, text);
            prop_assert_eq!(session_id, session);
            prop_assert_eq!(reasoning, None);
        }

        #[test]
        fn tool_calls_preserve_correlation_and_arguments(
            call in any::<String>(), name in any::<String>(), args in any::<String>(), session in any::<String>(),
        ) {
            let msg = ServerMessage::ToolCall { call_id: call.clone(), name: name.clone(), arguments: args.clone(), session_id: session.clone() };
            let raw = serde_json::to_string(&msg).unwrap();
            let ServerMessage::ToolCall { call_id, name: actual_name, arguments, session_id } = serde_json::from_str(&raw).unwrap() else {
                return Err(TestCaseError::fail("wrong tool call event"));
            };
            prop_assert_eq!(call_id, call);
            prop_assert_eq!(actual_name, name);
            prop_assert_eq!(arguments, args);
            prop_assert_eq!(session_id, session);
        }
    }
}

#[test]
fn test_client_message_serialize_ping() {
    let msg = ClientMessage::Ping;
    let json = serde_json::to_string(&msg).unwrap();
    assert!(json.contains("ping"));
}

#[test]
fn test_client_message_serialize_interrupt() {
    let msg = ClientMessage::Interrupt;
    let json = serde_json::to_string(&msg).unwrap();
    assert!(json.contains("interrupt"));
}

#[test]
fn test_error_code_serialization() {
    let code = ErrorCode::SessionNotFound;
    let json = serde_json::to_string(&code).unwrap();
    assert!(json.contains("SESSION_NOT_FOUND"));
}

#[test]
fn test_error_code_all_variants() {
    let codes = [
        ErrorCode::AuthenticationFailed,
        ErrorCode::SessionNotFound,
        ErrorCode::InvalidMessage,
        ErrorCode::ToolExecutionFailed,
        ErrorCode::RateLimitExceeded,
        ErrorCode::InternalError,
    ];
    for code in &codes {
        let json = serde_json::to_string(code).unwrap();
        assert!(!json.is_empty());
        let _: ErrorCode = serde_json::from_str(&json).unwrap();
    }
}

#[test]
fn test_client_message_roundtrip() {
    let msg = ClientMessage::Interrupt;
    let json = serde_json::to_string(&msg).unwrap();
    let deser: ClientMessage = serde_json::from_str(&json).unwrap();
    match deser {
        ClientMessage::Interrupt => {}
        _ => panic!("Expected Interrupt"),
    }
}

#[test]
fn test_prompt_mode_serialize_snake_case() {
    let steer = PromptMode::Steer;
    let json = serde_json::to_string(&steer).unwrap();
    assert_eq!(json, "\"steer\"");

    let follow_up = PromptMode::FollowUp;
    let json = serde_json::to_string(&follow_up).unwrap();
    assert_eq!(json, "\"follow_up\"");
}

#[test]
fn test_prompt_mode_deserialize_cases() {
    let steer: PromptMode = serde_json::from_str("\"steer\"").unwrap();
    assert_eq!(steer, PromptMode::Steer);

    let follow_up: PromptMode = serde_json::from_str("\"follow_up\"").unwrap();
    assert_eq!(follow_up, PromptMode::FollowUp);
}

#[test]
fn test_prompt_mode_default_is_steer() {
    let default_mode: PromptMode = Default::default();
    assert_eq!(default_mode, PromptMode::Steer);
}

#[test]
fn upload_sends_a_null_path_and_accepts_a_missing_one() {
    let msg = ClientMessage::WorkspaceFileAction {
        action: WorkspaceFileActionPayload::UploadWorkspaceFile {
            workspace_id: "ws".into(),
            path: None,
            name: "note.txt".into(),
            data_b64: "aGk=".into(),
        },
    };
    let json = serde_json::to_string(&msg).unwrap();
    assert!(
        json.contains("\"path\":null"),
        "omitted path used to fail the server parse: {json}"
    );
    let parsed: ClientMessage = serde_json::from_str(&json).unwrap();
    match parsed {
        ClientMessage::WorkspaceFileAction {
            action: WorkspaceFileActionPayload::UploadWorkspaceFile { path, name, .. },
        } => {
            assert_eq!(path, None);
            assert_eq!(name, "note.txt");
        }
        other => panic!("expected upload, got {other:?}"),
    }

    let omitted = r#"{"type":"workspace_file_action","payload":{"action":{"op":"upload_workspace_file","args":{"workspace_id":"ws","name":"note.txt","data_b64":"aGk="}}}}"#;
    let parsed: ClientMessage = serde_json::from_str(omitted).unwrap();
    match parsed {
        ClientMessage::WorkspaceFileAction {
            action: WorkspaceFileActionPayload::UploadWorkspaceFile { path, .. },
        } => assert_eq!(path, None),
        other => panic!("expected upload, got {other:?}"),
    }
}

#[test]
fn file_list_row_accepts_omitted_metadata() {
    let json = r#"{"path":"shared/note.txt","name":"note.txt"}"#;
    let row: WorkspaceFileData = serde_json::from_str(json).unwrap();
    assert_eq!(row.path, "shared/note.txt");
    assert_eq!(row.size, 0);
    assert!(row.mime.is_empty());
}

#[test]
fn workspace_diff_request_and_answer_cross_the_wire_as_documented() {
    use ri_sdk::protocol::{ServerMessage, WorkspaceDiffData};

    let request = ClientMessage::WorkspaceFileAction {
        action: WorkspaceFileActionPayload::GetWorkspaceDiff {
            workspace_id: "ws-1".into(),
            session_id: Some("s-1".into()),
        },
    };
    let json = serde_json::to_string(&request).unwrap();
    assert!(
        json.contains(r#""op":"get_workspace_diff""#),
        "the request op is stable: {json}"
    );
    assert!(
        json.contains(r#""args":{"workspace_id":"ws-1","session_id":"s-1"}"#),
        "the request args are stable: {json}"
    );

    // A workspace-wide request may leave `session_id` out entirely.
    let workspace_wide = r#"{"type":"workspace_file_action","payload":{"action":{"op":"get_workspace_diff","args":{"workspace_id":"ws-1"}}}}"#;
    let parsed: ClientMessage = serde_json::from_str(workspace_wide).unwrap();
    match parsed {
        ClientMessage::WorkspaceFileAction {
            action: WorkspaceFileActionPayload::GetWorkspaceDiff { session_id, .. },
        } => assert_eq!(session_id, None),
        other => panic!("expected get_workspace_diff, got {other:?}"),
    }

    let answer = ServerMessage::WorkspaceDiff {
        diff: WorkspaceDiffData {
            workspace_id: "ws-1".into(),
            is_git_repo: true,
            root_dir: "/repos/project".into(),
            branch: Some("ri/session-1".into()),
            diff: "diff --git a/a.txt b/a.txt\n--- a/a.txt\n+++ b/a.txt\n@@ -1 +1 @@\n-x\n+y\n"
                .into(),
            stat: " 1 file changed, 1 insertion(+), 1 deletion(-)\n".into(),
            untracked: vec!["notes.txt".into()],
            truncated: false,
            error: None,
        },
    };
    let json = serde_json::to_string(&answer).unwrap();
    assert!(
        json.starts_with(r#"{"type":"workspace_diff","payload":{"diff":{"workspace_id":"ws-1""#),
        "the answer envelope is stable: {json}"
    );
    for field in [
        "\"is_git_repo\":true",
        "\"root_dir\":\"/repos/project\"",
        "\"branch\":\"ri/session-1\"",
        "\"stat\":",
        "\"untracked\":[\"notes.txt\"]",
        "\"truncated\":false",
    ] {
        assert!(json.contains(field), "missing {field} in {json}");
    }
    let parsed: ServerMessage = serde_json::from_str(&json).unwrap();
    match parsed {
        ServerMessage::WorkspaceDiff { diff } => {
            assert!(diff.is_git_repo);
            assert_eq!(diff.untracked, vec!["notes.txt".to_string()]);
            assert!(diff.error.is_none());
        }
        other => panic!("expected workspace_diff, got {other:?}"),
    }
}

mod limits_protocol {
    use super::*;
    use ri_sdk::protocol::{
        LimitSource, LimitWindow, PlanKind, PlanLimits, PlanStatus, UsageWindow,
    };

    #[test]
    fn ceiling_requests_round_trip_and_omit_a_cleared_ceiling() {
        let set = ClientMessage::SetProviderCeiling {
            provider: "anthropic".into(),
            window: LimitWindow::FiveHour,
            tokens: Some(1_500_000),
        };
        let json = serde_json::to_string(&set).unwrap();
        assert!(json.contains(r#""set_provider_ceiling""#), "{json}");
        assert!(json.contains(r#""window":"five_hour""#), "{json}");
        match serde_json::from_str::<ClientMessage>(&json).unwrap() {
            ClientMessage::SetProviderCeiling {
                provider,
                window,
                tokens,
            } => {
                assert_eq!(provider, "anthropic");
                assert_eq!(window, LimitWindow::FiveHour);
                assert_eq!(tokens, Some(1_500_000));
            }
            other => panic!("decoded as {other:?}"),
        }

        let cleared = ClientMessage::SetProviderCeiling {
            provider: "anthropic".into(),
            window: LimitWindow::Weekly,
            tokens: None,
        };
        let json = serde_json::to_string(&cleared).unwrap();
        assert!(
            !json.contains("tokens"),
            "an absent ceiling must not encode as null: {json}"
        );
        assert!(json.contains(r#""window":"weekly""#), "{json}");
    }

    #[test]
    fn limits_data_round_trips_with_its_windows() {
        let plan = PlanLimits {
            provider: "anthropic".into(),
            kind: PlanKind::Subscription,
            status: PlanStatus::NearLimit,
            windows: vec![
                UsageWindow {
                    window: LimitWindow::FiveHour,
                    used_tokens: 680_000,
                    requests: 41,
                    ceiling_tokens: Some(1_000_000),
                    clears_at: Some(1_700_000_000),
                    source: LimitSource::Local,
                },
                UsageWindow {
                    window: LimitWindow::Weekly,
                    used_tokens: 0,
                    requests: 0,
                    ceiling_tokens: None,
                    clears_at: None,
                    source: LimitSource::Local,
                },
            ],
            note: None,
        };
        let message = ServerMessage::LimitsData {
            plans: vec![plan],
            generated_at: 1_699_999_000,
        };
        let json = serde_json::to_string(&message).unwrap();
        assert!(json.contains(r#""limits_data""#), "{json}");
        match serde_json::from_str::<ServerMessage>(&json).unwrap() {
            ServerMessage::LimitsData {
                plans,
                generated_at,
            } => {
                assert_eq!(generated_at, 1_699_999_000);
                assert_eq!(plans.len(), 1);
                let plan = &plans[0];
                assert_eq!(plan.status, PlanStatus::NearLimit);
                assert_eq!(plan.kind, PlanKind::Subscription);
                assert_eq!(plan.windows[0].window, LimitWindow::FiveHour);
                assert_eq!(plan.windows[0].ceiling_tokens, Some(1_000_000));
                assert_eq!(plan.windows[1].ceiling_tokens, None);
            }
            other => panic!("decoded as {other:?}"),
        }
    }

    #[test]
    fn a_sparse_limits_payload_still_decodes() {
        let json = r#"{"type":"limits_data","payload":{"plans":[
            {"provider":"local","windows":[{"window":"weekly","used_tokens":5,"requests":1}]}
        ]}}"#;
        match serde_json::from_str::<ServerMessage>(json).unwrap() {
            ServerMessage::LimitsData { plans, .. } => {
                let plan = &plans[0];
                assert_eq!(plan.kind, PlanKind::ApiKey);
                assert_eq!(plan.status, PlanStatus::Healthy);
                assert_eq!(plan.windows[0].ceiling_tokens, None);
                assert_eq!(plan.windows[0].clears_at, None);
                assert_eq!(plan.windows[0].source, LimitSource::Local);
            }
            other => panic!("decoded as {other:?}"),
        }
    }

    #[test]
    fn only_a_subscription_is_metered_in_windows() {
        assert_eq!(
            PlanKind::Subscription.windows(),
            &[LimitWindow::FiveHour, LimitWindow::Weekly]
        );
        assert!(PlanKind::ApiKey.windows().is_empty());
        assert!(PlanKind::Local.windows().is_empty());
        assert!(PlanKind::Subscription.meters(LimitWindow::Weekly));
        assert!(!PlanKind::ApiKey.meters(LimitWindow::FiveHour));
        assert!(!PlanKind::Local.meters(LimitWindow::FiveHour));
    }

    #[test]
    fn a_windowless_plan_crosses_the_wire_as_per_token() {
        let plan = PlanLimits {
            provider: "openai".into(),
            kind: PlanKind::ApiKey,
            status: PlanStatus::PerToken,
            windows: Vec::new(),
            note: None,
        };
        let json = serde_json::to_string(&plan).unwrap();
        assert!(json.contains(r#""status":"per_token""#), "{json}");
        assert!(json.contains(r#""windows":[]"#), "{json}");
        let back: PlanLimits = serde_json::from_str(&json).unwrap();
        assert_eq!(back.status, PlanStatus::PerToken);
        assert!(back.tightest().is_none());
        assert_eq!(PlanStatus::PerToken.as_str(), "per token");
        assert!(PlanStatus::PerToken.is_usable());
        assert_eq!(
            serde_json::from_str::<PlanStatus>(r#""a_status_from_a_newer_server""#).ok(),
            None,
            "an unknown status is an error rather than a silent default"
        );
    }

    #[test]
    fn a_window_has_a_ratio_only_when_it_has_a_ceiling() {
        let mut window = UsageWindow {
            window: LimitWindow::FiveHour,
            used_tokens: 500,
            requests: 2,
            ceiling_tokens: None,
            clears_at: None,
            source: LimitSource::Local,
        };
        assert_eq!(window.used_ratio(), None);
        assert!(!window.is_spent());

        window.ceiling_tokens = Some(1_000);
        assert_eq!(window.used_ratio(), Some(0.5));
        assert!(!window.is_spent());

        window.used_tokens = 4_000;
        assert_eq!(window.used_ratio(), Some(1.0));
        assert!(window.is_spent());

        window.ceiling_tokens = Some(0);
        assert_eq!(window.used_ratio(), None);
        assert!(!window.is_spent());
    }

    #[test]
    fn the_tightest_window_prefers_spent_then_busiest() {
        let window = |window, used_tokens, ceiling_tokens| UsageWindow {
            window,
            used_tokens,
            requests: 1,
            ceiling_tokens,
            clears_at: Some(1_700_000_000),
            source: LimitSource::Local,
        };
        let mut plan = PlanLimits {
            provider: "p".into(),
            kind: PlanKind::ApiKey,
            status: PlanStatus::Healthy,
            windows: vec![
                window(LimitWindow::FiveHour, 10, Some(100)),
                window(LimitWindow::Weekly, 900, Some(1_000)),
            ],
            note: None,
        };
        assert_eq!(
            plan.tightest().map(|w| w.window),
            Some(LimitWindow::Weekly),
            "the weekly window is at 90% and is the one to show"
        );

        plan.windows[0].used_tokens = 100;
        assert_eq!(
            plan.tightest().map(|w| w.window),
            Some(LimitWindow::FiveHour),
            "a spent window outranks a busier one that still has room"
        );

        assert_eq!(
            plan.next_reset().map(|(w, _)| w),
            Some(LimitWindow::FiveHour)
        );
    }

    #[test]
    fn window_labels_and_periods_match_what_providers_meter() {
        assert_eq!(LimitWindow::FiveHour.period_secs(), 5 * 3600);
        assert_eq!(LimitWindow::Weekly.period_secs(), 7 * 24 * 3600);
        assert_eq!(LimitWindow::FiveHour.label(), "5-hour window");
        assert_eq!(LimitWindow::ALL[0], LimitWindow::FiveHour);
        assert_eq!(LimitWindow::ALL[1], LimitWindow::Weekly);
    }
}

#[test]
fn context_compacted_roundtrips_over_the_wire() {
    let msg = ServerMessage::ContextCompacted {
        session_id: "sess-1".into(),
        folded_messages: 24,
        kept_messages: 2,
        tokens_before: 148_200,
        tokens_after: 6_100,
        reason: "context-window pressure".into(),
    };
    let raw = serde_json::to_string(&msg).unwrap();
    assert!(
        raw.contains(r#""type":"context_compacted""#),
        "wire tag must match protocol: {raw}"
    );
    let parsed: ServerMessage = serde_json::from_str(&raw).unwrap();
    match parsed {
        ServerMessage::ContextCompacted {
            session_id,
            folded_messages,
            kept_messages,
            tokens_before,
            tokens_after,
            reason,
        } => {
            assert_eq!(session_id, "sess-1");
            assert_eq!(folded_messages, 24);
            assert_eq!(kept_messages, 2);
            assert_eq!(tokens_before, 148_200);
            assert_eq!(tokens_after, 6_100);
            assert_eq!(reason, "context-window pressure");
        }
        other => panic!("unexpected message: {other:?}"),
    }
}
