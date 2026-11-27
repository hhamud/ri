#[cfg(test)]
mod tests {
    fn require_loopback(test: &str) -> bool {
        match std::net::TcpListener::bind("127.0.0.1:0") {
            Ok(listener) => {
                drop(listener);
                true
            }
            Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => {
                eprintln!("skipping {test}: loopback unavailable: {error}");
                false
            }
            Err(error) => panic!("could not verify loopback: {error}"),
        }
    }
    use crate::chatgpt_impl::chatgpt::*;
    use crate::Engine;
    use crate::PromptExecutionRequest;
    use ri_sdk::config::ModelConfig;
    use ri_sdk::content::ContentField;
    use ri_sdk::message::MessageRole;
    use ri_sdk::registry::ToolRegistry;
    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use tokio::sync::mpsc;

    fn jwt(payload: &str) -> String {
        use base64::Engine;
        let engine = base64::engine::general_purpose::URL_SAFE_NO_PAD;
        let head = engine.encode(br#"{"alg":"HS256"}"#);
        let body = engine.encode(payload.as_bytes());
        format!("{head}.{body}.{}", engine.encode(b"test-signature"))
    }

    fn session_token(account: &str) -> String {
        jwt(&format!(
            r#"{{"aud":["https://api.openai.com/v1"],"https://api.openai.com/auth":{{"chatgpt_account_id":"{account}"}}}}"#
        ))
    }

    struct Hit {
        method: String,
        path: String,
        auth: String,
        account: String,
        originator: String,
        user_agent: String,
        accept: String,
        body: String,
    }

    struct StandIn {
        hits: Mutex<Vec<Hit>>,
        responses: Mutex<Vec<String>>,
    }

    async fn serve(responses: Vec<String>) -> (u16, Arc<StandIn>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let api = Arc::new(StandIn {
            hits: Mutex::new(Vec::new()),
            responses: Mutex::new(responses),
        });
        let shared = api.clone();
        tokio::spawn(async move {
            loop {
                let Ok((sock, _)) = listener.accept().await else {
                    break;
                };
                let api = shared.clone();
                tokio::spawn(async move { record(sock, api).await });
            }
        });
        (port, api)
    }

    async fn record(mut sock: tokio::net::TcpStream, api: Arc<StandIn>) {
        let mut buf = Vec::new();
        let mut tmp = [0u8; 8192];
        let header_end = loop {
            let n =
                match tokio::time::timeout(std::time::Duration::from_secs(3), sock.read(&mut tmp))
                    .await
                {
                    Ok(Ok(0)) | Ok(Err(_)) | Err(_) => return,
                    Ok(Ok(n)) => n,
                };
            buf.extend_from_slice(&tmp[..n]);
            if let Some(pos) = buf.windows(4).position(|window| window == b"\r\n\r\n") {
                break pos;
            }
        };
        let head = String::from_utf8_lossy(&buf[..header_end]).to_string();
        let mut lines = head.lines();
        let request = lines.next().unwrap_or("");
        let mut parts = request.split_whitespace();
        let method = parts.next().unwrap_or("").to_string();
        let path = parts.next().unwrap_or("").to_string();
        let mut auth = String::new();
        let mut account = String::new();
        let mut originator = String::new();
        let mut user_agent = String::new();
        let mut accept = String::new();
        let mut length = 0usize;
        for line in lines {
            let Some((name, value)) = line.split_once(':') else {
                continue;
            };
            let value = value.trim();
            if name.eq_ignore_ascii_case("authorization") {
                auth = value.to_string();
            } else if name.eq_ignore_ascii_case("chatgpt-account-id") {
                account = value.to_string();
            } else if name.eq_ignore_ascii_case("originator") {
                originator = value.to_string();
            } else if name.eq_ignore_ascii_case("user-agent") {
                user_agent = value.to_string();
            } else if name.eq_ignore_ascii_case("accept") {
                accept = value.to_string();
            } else if name.eq_ignore_ascii_case("content-length") {
                length = value.parse().unwrap_or(0);
            }
        }
        let mut body = buf[header_end + 4..].to_vec();
        while body.len() < length {
            let n = match sock.read(&mut tmp).await {
                Ok(0) | Err(_) => break,
                Ok(n) => n,
            };
            body.extend_from_slice(&tmp[..n]);
        }
        body.truncate(length);
        if method != "POST" {
            let _ = sock
                .write_all(
                    b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                )
                .await;
            return;
        }
        api.hits.lock().unwrap().push(Hit {
            method,
            path,
            auth,
            account,
            originator,
            user_agent,
            accept,
            body: String::from_utf8_lossy(&body).into_owned(),
        });
        let response = {
            let mut responses = api.responses.lock().unwrap();
            if responses.is_empty() {
                "HTTP/1.1 500 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_string()
            } else {
                responses.remove(0)
            }
        };
        let _ = sock.write_all(response.as_bytes()).await;
    }

    fn sse(events: &[&str]) -> String {
        let mut body = String::new();
        for event in events {
            body.push_str("data: ");
            body.push_str(event);
            body.push_str("\n\n");
        }
        format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        )
    }

    fn http_status(status: u16, body: &str) -> String {
        format!(
            "HTTP/1.1 {status} Unauthorized\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
    }

    fn chat_sse(content: &str) -> String {
        #[derive(serde::Serialize)]
        struct Chunk<'a> {
            id: &'static str,
            object: &'static str,
            choices: Vec<Choice<'a>>,
        }
        #[derive(serde::Serialize)]
        struct Choice<'a> {
            index: usize,
            delta: Delta<'a>,
            finish_reason: Option<&'static str>,
        }
        #[derive(serde::Serialize)]
        struct Delta<'a> {
            content: &'a str,
        }
        let payload = Chunk {
            id: "c1",
            object: "chat.completion.chunk",
            choices: vec![Choice {
                index: 0,
                delta: Delta { content },
                finish_reason: None,
            }],
        };
        let payload = serde_json::to_string(&payload).unwrap();
        sse(&[&payload, "[DONE]"])
    }

    async fn run_prompt(
        api_url: &str,
        api_key: Option<String>,
        prompt: &str,
        origin: Option<&str>,
    ) -> anyhow::Result<String> {
        let workspace = tempfile::tempdir().expect("workspace");
        let engine = Engine::new(
            ToolRegistry::new(),
            ModelConfig {
                api_url: api_url.to_string(),
                model: "mock-model".to_string(),
                chatgpt_origin: origin.map(str::to_string),
                ..Default::default()
            },
        );
        let (event_tx, _rx) = mpsc::unbounded_channel();
        engine
            .process_prompt(PromptExecutionRequest {
                prompt: prompt.to_string(),
                history: Vec::new(),
                compacted_summary: None,
                summarizer_override: None,
                context_override: None,
                api_key,
                model_override: None,
                provider_override: None,
                persona_prompt: Some("be brief".to_string()),
                api_url_override: None,
                api_key_override: None,
                max_tokens_override: None,
                attachments: None,
                supports_vision: false,
                session_id: None,
                thinking_level: None,
                working_dir: workspace.path().to_path_buf(),
                event_tx,
                cancel_token: tokio_util::sync::CancellationToken::new(),
                steer_rx: None,
            })
            .await
    }

    #[test]
    fn responses_body_converts_a_chat_completion() {
        #[derive(schemars::JsonSchema)]
        struct Empty {}

        let chat = crate::api_types::ChatCompletionRequest {
            model: "gpt-test".to_string(),
            messages: vec![
                crate::api_types::ChatMessage {
                    role: MessageRole::System,
                    content: ContentField::text(""),
                    tool_calls: None,
                    tool_call_id: None,
                    reasoning_content: None,
                },
                crate::api_types::ChatMessage {
                    role: MessageRole::System,
                    content: ContentField::text("be brief"),
                    tool_calls: None,
                    tool_call_id: None,
                    reasoning_content: None,
                },
                crate::api_types::ChatMessage {
                    role: MessageRole::User,
                    content: ContentField::text("hi"),
                    tool_calls: None,
                    tool_call_id: None,
                    reasoning_content: None,
                },
                crate::api_types::ChatMessage {
                    role: MessageRole::Assistant,
                    content: ContentField::text("looking"),
                    tool_calls: Some(vec![crate::api_types::ToolCall {
                        id: "call-1".to_string(),
                        call_type: "function".to_string(),
                        function: crate::api_types::FunctionCall {
                            name: "bash".to_string(),
                            arguments: r#"{"command":"pwd"}"#.to_string(),
                        },
                    }]),
                    tool_call_id: None,
                    reasoning_content: None,
                },
                crate::api_types::ChatMessage {
                    role: MessageRole::Tool,
                    content: ContentField::text("done"),
                    tool_calls: None,
                    tool_call_id: Some("call-1".to_string()),
                    reasoning_content: None,
                },
            ],
            tools: Some(vec![crate::api_types::ToolDefinition {
                tool_type: "function".to_string(),
                function: crate::api_types::ToolFunctionDef {
                    name: "bash".to_string(),
                    description: "run".to_string(),
                    parameters: schemars::schema_for!(Empty),
                },
            }]),
            tool_choice: None,
            parallel_tool_calls: None,
            max_tokens: None,
            temperature: None,
            reasoning_effort: Some("low".to_string()),
            stream: Some(true),
        };
        let body = responses_body(&chat);
        assert_eq!(body.model, "gpt-test");
        assert!(body.stream);
        assert!(!body.store);
        assert!(body.include.is_empty());
        assert_eq!(body.reasoning.as_ref().unwrap().effort, "low");
        assert_eq!(body.tool_choice.as_deref(), Some("auto"));
        assert_eq!(body.parallel_tool_calls, Some(true));
        assert_eq!(body.tools.as_ref().unwrap()[0].name, "bash");
        assert_eq!(body.input.len(), 5);

        let plain = crate::api_types::ChatCompletionRequest {
            model: "gpt-test".to_string(),
            messages: vec![crate::api_types::ChatMessage {
                role: MessageRole::User,
                content: ContentField::text("hi"),
                tool_calls: None,
                tool_call_id: None,
                reasoning_content: None,
            }],
            tools: None,
            tool_choice: None,
            parallel_tool_calls: None,
            max_tokens: None,
            temperature: None,
            reasoning_effort: None,
            stream: Some(true),
        };
        let plain = responses_body(&plain);
        assert!(plain.reasoning.is_none());
        assert!(plain.tools.is_none());
        assert!(plain.tool_choice.is_none());
        assert_eq!(plain.input.len(), 1);
    }

    #[test]
    fn codex_events_become_chat_chunks() {
        let mut stream = CodexStream::new();
        let text = stream
            .push(r#"{"type":"response.output_text.delta","delta":"po"}"#)
            .expect("text");
        assert_eq!(text, r#"{"choices":[{"delta":{"content":"po"}}]}"#);
        let reasoning = stream
            .push(r#"{"type":"response.reasoning_summary_text.delta","delta":"think"}"#)
            .expect("summary");
        assert_eq!(
            reasoning,
            r#"{"choices":[{"delta":{"reasoning_content":"think"}}]}"#
        );
        let other = stream
            .push(r#"{"type":"response.reasoning_text.delta","delta":"more"}"#)
            .expect("reasoning");
        assert_eq!(
            other,
            r#"{"choices":[{"delta":{"reasoning_content":"more"}}]}"#
        );
        assert!(stream.push(r#"{"type":"response.completed"}"#).is_none());

        let mut deltas = CodexStream::new();
        let added = deltas
            .push(r#"{"type":"response.output_item.added","output_index":0,"item":{"type":"function_call","call_id":"call-1","name":"bash"}}"#)
            .expect("added");
        assert!(added.contains("\"id\":\"call-1\""));
        assert!(added.contains("\"name\":\"bash\""));
        assert!(deltas
            .push(r#"{"type":"response.function_call_arguments.delta","output_index":0,"delta":"{\"command\":"}"#)
            .unwrap()
            .contains("\"arguments\":\"{\\\"command\\\":\""));
        assert!(deltas
            .push(r#"{"type":"response.function_call_arguments.done","output_index":0,"arguments":"{\"command\":\"pwd\"}"}"#)
            .is_none());

        let mut done_only = CodexStream::new();
        let done = done_only
            .push(r#"{"type":"response.function_call_arguments.done","output_index":1,"arguments":"{\"command\":\"pwd\"}"}"#)
            .expect("done");
        assert!(done.contains("\"index\":1"));
        assert!(
            done.contains("\"arguments\":\"{\\\"command\\\":\\\"pwd\\\"}\"")
                || done.contains("pwd")
        );
    }

    #[test]
    fn unset_prompt_origin_is_the_chatgpt_codex_host() {
        // No configured origin and no usable one from the environment both
        // fall back to the public Codex host.
        assert_eq!(
            chatgpt_backend_origin(None),
            "https://chatgpt.com/backend-api/codex"
        );
        assert_eq!(
            chatgpt_backend_origin(Some("  ")),
            "https://chatgpt.com/backend-api/codex"
        );
        assert_eq!(
            chatgpt_backend_origin(Some("http://stand-in:1/")),
            "http://stand-in:1"
        );
    }

    #[test]
    fn session_prompt_returns_responses_text() {
        if !require_loopback("session_prompt_returns_responses_text") {
            return;
        }
        let token = session_token("  acct-sentinel  ");
        assert!(chatgpt_session(&token).is_some());
        assert!(chatgpt_session("sk-platform").is_none());
        assert!(chatgpt_session(&jwt(r#"{"sub":"user"}"#)).is_none());
        assert!(chatgpt_session(&session_token("   ")).is_none());
        assert!(chatgpt_session(&jwt("not-json")).is_none());
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let (chat_port, chat) = serve(vec![sse(&[
                r#"{"type":"response.output_text.delta","delta":"po"}"#,
                r#"{"type":"response.output_text.delta","delta":"ng"}"#,
            ])])
            .await;
            let (api_port, api) = serve(vec![chat_sse("wrong")]).await;
            let origin = format!("http://127.0.0.1:{chat_port}");
            let result = run_prompt(
                &format!("http://127.0.0.1:{api_port}/v1"),
                Some(token.clone()),
                "hi",
                Some(&origin),
            )
            .await;
            assert_eq!(result.as_deref().unwrap(), "pong");
            assert!(api.hits.lock().unwrap().is_empty());
            let hits = chat.hits.lock().unwrap();
            assert_eq!(hits.len(), 1);
            assert_eq!(hits[0].method, "POST");
            assert_eq!(hits[0].path, "/responses");
            assert_eq!(hits[0].auth, format!("Bearer {token}"));
            assert_eq!(hits[0].account, "acct-sentinel");
            assert_eq!(hits[0].originator, "codex_cli_rs");
            assert_eq!(hits[0].user_agent, "codex_cli_rs/0.0.0");
            assert_eq!(hits[0].accept, "text/event-stream");
            let body: CodexRequest = serde_json::from_str(&hits[0].body).unwrap();
            assert_eq!(body.model, "mock-model");
            assert!(body.stream);
            assert!(!body.store);
            match (&body.input[0], &body.input[1]) {
                (
                    CodexInput::Message { role, content },
                    CodexInput::Message {
                        role: role2,
                        content: content2,
                    },
                ) => {
                    assert_eq!(*role, MessageRole::Developer);
                    assert_eq!(content[0].text, "be brief");
                    assert_eq!(*role2, MessageRole::User);
                    assert_eq!(content2[0].text, "hi");
                }
                _ => panic!("expected two message inputs"),
            }
        });
    }

    #[test]
    fn session_prompt_runs_a_function_call() {
        if !require_loopback("session_prompt_runs_a_function_call") {
            return;
        }
        let token = session_token("acct-sentinel");
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let (chat_port, chat) = serve(vec![
                sse(&[
                    r#"{"type":"response.output_item.added","output_index":0,"item":{"type":"function_call","call_id":"call-1","name":"bash"}}"#,
                    r#"{"type":"response.function_call_arguments.done","output_index":0,"arguments":"{\"command\":\"pwd\"}"}"#,
                ]),
                sse(&[r#"{"type":"response.output_text.delta","delta":"ran"}"#]),
            ])
            .await;
            let origin = format!("http://127.0.0.1:{chat_port}");
            let result = run_prompt("http://127.0.0.1:9/v1", Some(token), "hi", Some(&origin)
            )
                .await
                .expect("prompt");
            assert_eq!(result, "ran");
            let hits = chat.hits.lock().unwrap();
            assert_eq!(hits.len(), 2);
            let second: CodexRequest = serde_json::from_str(&hits[1].body).unwrap();
            assert!(second.input.iter().any(|item| matches!(
                item,
                CodexInput::FunctionCall { call_id, name, arguments }
                    if call_id == "call-1" && name == "bash" && arguments == "{\"command\":\"pwd\"}"
            )));
            assert!(second.input.iter().any(|item| matches!(
                item,
                CodexInput::FunctionCallOutput { call_id, .. } if call_id == "call-1"
            )));
        });
    }

    #[test]
    fn session_prompt_ignores_a_leading_reasoning_item() {
        if !require_loopback("session_prompt_ignores_a_leading_reasoning_item") {
            return;
        }
        let token = session_token("acct-sentinel");
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let (chat_port, chat) = serve(vec![
                sse(&[
                    r#"{"type":"response.output_item.added","output_index":0,"item":{"type":"reasoning","id":"rs_1"}}"#,
                    r#"{"type":"response.reasoning_summary_text.delta","delta":"think"}"#,
                    r#"{"type":"response.output_item.added","output_index":1,"item":{"type":"function_call","call_id":"call-bash","name":"bash"}}"#,
                    r#"{"type":"response.function_call_arguments.delta","output_index":1,"delta":"{\"command\":\"pwd\"}"}"#,
                    r#"{"type":"response.function_call_arguments.done","output_index":1,"arguments":"{\"command\":\"pwd\"}"}"#,
                ]),
                sse(&[r#"{"type":"response.output_text.delta","delta":"ran"}"#]),
            ])
            .await;
            let origin = format!("http://127.0.0.1:{chat_port}");
            let result = run_prompt("http://127.0.0.1:9/v1", Some(token), "hi", Some(&origin)
            )
                .await
                .expect("prompt");
            assert_eq!(result, "ran");
            let hits = chat.hits.lock().unwrap();
            assert_eq!(hits.len(), 2);
            let second: CodexRequest = serde_json::from_str(&hits[1].body).unwrap();
            let calls: Vec<_> = second
                .input
                .iter()
                .filter_map(|item| match item {
                    CodexInput::FunctionCall { call_id, name, arguments } => {
                        Some((call_id, name, arguments))
                    }
                    _ => None,
                })
                .collect();
            assert_eq!(calls.len(), 1);
            assert_eq!(calls[0].1, "bash");
            assert_eq!(calls[0].0, "call-bash");
            assert_eq!(calls[0].2, "{\"command\":\"pwd\"}");
            let outputs: Vec<_> = second
                .input
                .iter()
                .filter_map(|item| match item {
                    CodexInput::FunctionCallOutput { call_id, .. } => Some(call_id),
                    _ => None,
                })
                .collect();
            assert_eq!(outputs.len(), 1);
            assert_eq!(outputs[0], "call-bash");
        });
    }

    #[test]
    fn platform_prompt_stays_on_chat_completions() {
        if !require_loopback("platform_prompt_stays_on_chat_completions") {
            return;
        }
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            for key in [
                Some("sk-platform".to_string()),
                None,
                Some(jwt(r#"{"sub":"user"}"#)),
            ] {
                let (chat_port, chat) = serve(vec![sse(&[
                    r#"{"type":"response.output_text.delta","delta":"hidden"}"#,
                ])])
                .await;
                let (api_port, api) = serve(vec![chat_sse("platform")]).await;
                let origin = format!("http://127.0.0.1:{chat_port}");
                let result = run_prompt(
                    &format!("http://127.0.0.1:{api_port}/v1"),
                    key,
                    "hi",
                    Some(&origin),
                )
                .await;
                assert_eq!(result.as_deref().unwrap(), "platform");
                assert!(chat.hits.lock().unwrap().is_empty());
                let hits = api.hits.lock().unwrap();
                assert_eq!(hits.len(), 1);
                assert_eq!(hits[0].path, "/v1/chat/completions");
                let body: crate::api_types::ChatCompletionRequest =
                    serde_json::from_str(&hits[0].body).unwrap();
                assert_eq!(body.model, "mock-model");
                assert!(!body.messages.is_empty());
            }
        });
    }

    #[test]
    fn session_prompt_failure_hides_the_account() {
        if !require_loopback("session_prompt_failure_hides_the_account") {
            return;
        }
        let token = session_token("acct-sentinel");
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let body = format!(r#"{{"error":"acct-sentinel {token}"}}"#);
            let (chat_port, chat) = serve(vec![http_status(401, &body)]).await;
            let (api_port, api) = serve(vec![http_status(401, &body)]).await;
            let origin = format!("http://127.0.0.1:{chat_port}");
            let error = run_prompt(
                &format!("http://127.0.0.1:{api_port}/v1"),
                Some(token.clone()),
                "hi",
                Some(&origin),
            )
            .await
            .expect_err("401");
            assert!(api.hits.lock().unwrap().is_empty());
            assert_eq!(chat.hits.lock().unwrap().len(), 1);
            assert!(error.to_string().contains("Provider request failed (401"));
            assert!(!error.to_string().contains("acct-sentinel"));
            assert!(!error.to_string().contains(&token));
        });
    }
}
