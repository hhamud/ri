//! ChatGPT session prompts use the Codex responses endpoint.
//!
//! A session token is the same three-segment JWT the model catalog recognizes.
//! Everything else stays on chat completions.

use ri_sdk::message::MessageRole;
pub const CHATGPT_BACKEND_ORIGIN: &str = "https://chatgpt.com/backend-api/codex";

#[derive(serde::Deserialize)]
pub struct JwtClaims {
    #[serde(rename = "https://api.openai.com/auth")]
    pub auth: AuthClaim,
}

#[derive(serde::Deserialize)]
pub struct AuthClaim {
    pub chatgpt_account_id: String,
}

pub struct ChatGptSession {
    pub account_id: String,
}

/// Resolve the Codex backend origin: the caller's configured value wins, then
/// the public host.
pub fn chatgpt_backend_origin(configured: Option<&str>) -> String {
    let non_empty = |value: &str| {
        let trimmed = value.trim();
        (!trimmed.is_empty()).then(|| trimmed.trim_end_matches('/').to_string())
    };
    configured
        .and_then(non_empty)
        .unwrap_or_else(|| CHATGPT_BACKEND_ORIGIN.to_string())
}

pub fn chatgpt_session(token: &str) -> Option<ChatGptSession> {
    let mut validation = jsonwebtoken::Validation::default();
    // Inspect claims for routing; the remote provider authenticates the bearer.
    validation.insecure_disable_signature_validation();
    validation.validate_exp = false;
    validation.validate_aud = false;
    validation.required_spec_claims.clear();
    let decoded = jsonwebtoken::decode::<JwtClaims>(
        token,
        &jsonwebtoken::DecodingKey::from_secret(&[]),
        &validation,
    )
    .ok()?;
    let account = decoded.claims.auth.chatgpt_account_id.trim();
    if account.is_empty() {
        return None;
    }
    Some(ChatGptSession {
        account_id: account.to_string(),
    })
}

pub fn message_text(content: &ri_sdk::content::ContentField) -> String {
    content
        .blocks()
        .iter()
        .filter_map(|block| match block {
            ri_sdk::content::ContentBlock::Text { text } => Some(text.as_str()),
            ri_sdk::content::ContentBlock::ImageUrl { .. } => None,
        })
        .collect::<Vec<_>>()
        .join("")
}

pub fn responses_body(chat: &crate::api_types::ChatCompletionRequest) -> CodexRequest {
    let mut instructions = Vec::new();
    let mut input = Vec::new();
    for message in &chat.messages {
        let text = message_text(&message.content);
        if message.role == ri_sdk::message::MessageRole::System {
            if !text.trim().is_empty() {
                instructions.push(text);
            }
            continue;
        }
        if message.role == MessageRole::User || message.role == MessageRole::Assistant {
            if !text.is_empty() {
                let content_type = if message.role == MessageRole::Assistant {
                    "output_text"
                } else {
                    "input_text"
                };
                input.push(CodexInput::Message {
                    role: message.role,
                    content: vec![CodexContent {
                        kind: content_type.to_string(),
                        text,
                    }],
                });
            }
            if message.role == MessageRole::Assistant {
                if let Some(calls) = &message.tool_calls {
                    for call in calls {
                        input.push(CodexInput::FunctionCall {
                            call_id: call.id.clone(),
                            name: call.function.name.clone(),
                            arguments: call.function.arguments.clone(),
                        });
                    }
                }
            }
            continue;
        }
        if message.role == MessageRole::Tool {
            input.push(CodexInput::FunctionCallOutput {
                call_id: message.tool_call_id.clone().unwrap_or_default(),
                output: text,
            });
        }
    }
    if !instructions.is_empty() {
        input.insert(
            0,
            CodexInput::Message {
                role: MessageRole::Developer,
                content: vec![CodexContent {
                    kind: "input_text".to_string(),
                    text: instructions.join("\n\n"),
                }],
            },
        );
    }
    let tools = chat.tools.as_ref().map(|tools| {
        tools
            .iter()
            .map(|tool| CodexTool {
                kind: "function".to_string(),
                name: tool.function.name.clone(),
                description: tool.function.description.clone(),
                parameters: tool.function.parameters.clone(),
            })
            .collect::<Vec<_>>()
    });
    CodexRequest {
        model: chat.model.clone(),
        stream: true,
        store: false,
        include: Vec::new(),
        input,
        reasoning: chat.reasoning_effort.as_ref().map(|effort| CodexReasoning {
            effort: effort.clone(),
        }),
        tool_choice: tools.as_ref().map(|_| "auto".to_string()),
        parallel_tool_calls: tools.as_ref().map(|_| true),
        tools,
    }
}

#[derive(serde::Serialize, serde::Deserialize)]
pub struct CodexRequest {
    pub model: String,
    pub stream: bool,
    pub store: bool,
    pub include: Vec<String>,
    pub input: Vec<CodexInput>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<CodexReasoning>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_choice: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parallel_tool_calls: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tools: Option<Vec<CodexTool>>,
}

#[derive(serde::Serialize, serde::Deserialize)]
pub struct CodexReasoning {
    pub effort: String,
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(tag = "type")]
pub enum CodexInput {
    #[serde(rename = "message")]
    Message {
        role: ri_sdk::message::MessageRole,
        content: Vec<CodexContent>,
    },
    #[serde(rename = "function_call")]
    FunctionCall {
        call_id: String,
        name: String,
        arguments: String,
    },
    #[serde(rename = "function_call_output")]
    FunctionCallOutput { call_id: String, output: String },
}

#[derive(serde::Serialize, serde::Deserialize)]
pub struct CodexContent {
    #[serde(rename = "type")]
    pub kind: String,
    pub text: String,
}

#[derive(serde::Serialize, serde::Deserialize)]
pub struct CodexTool {
    #[serde(rename = "type")]
    pub kind: String,
    pub name: String,
    pub description: String,
    pub parameters: schemars::schema::RootSchema,
}

pub struct CodexStream {
    pub argument_deltas: std::collections::HashSet<u64>,
}

impl Default for CodexStream {
    fn default() -> Self {
        Self::new()
    }
}

impl CodexStream {
    pub fn new() -> Self {
        Self {
            argument_deltas: std::collections::HashSet::new(),
        }
    }

    pub fn push(&mut self, data: &str) -> Option<String> {
        let event: CodexEvent = serde_json::from_str(data).ok()?;
        match event.kind.as_str() {
            "response.output_text.delta" => Some(
                serde_json::to_string(&WireChunk::content(event.delta.unwrap_or_default())).ok()?,
            ),
            "response.reasoning_summary_text.delta" | "response.reasoning_text.delta" => Some(
                serde_json::to_string(&WireChunk::reasoning(event.delta.unwrap_or_default()))
                    .ok()?,
            ),
            "response.output_item.added" => {
                let item = event.item?;
                if item.kind != "function_call" {
                    return None;
                }
                Some(tool_chunk(
                    event.output_index.unwrap_or(0),
                    item.call_id.as_deref().unwrap_or(""),
                    item.name.as_deref().unwrap_or(""),
                    None,
                ))
            }
            "response.function_call_arguments.delta" => {
                let index = event.output_index.unwrap_or(0);
                self.argument_deltas.insert(index);
                Some(tool_chunk(
                    index,
                    "",
                    "",
                    event.delta.as_deref().or(event.arguments.as_deref()),
                ))
            }
            "response.function_call_arguments.done" => {
                let index = event.output_index.unwrap_or(0);
                if self.argument_deltas.contains(&index) {
                    return None;
                }
                Some(tool_chunk(
                    index,
                    "",
                    "",
                    event.arguments.as_deref().or(event.delta.as_deref()),
                ))
            }
            _ => None,
        }
    }
}

#[derive(serde::Deserialize)]
pub struct CodexEvent {
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub delta: Option<String>,
    #[serde(default)]
    pub arguments: Option<String>,
    #[serde(default)]
    pub output_index: Option<u64>,
    #[serde(default)]
    pub item: Option<CodexItem>,
}

#[derive(serde::Deserialize)]
pub struct CodexItem {
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub call_id: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
}

#[derive(serde::Serialize)]
pub struct WireChunk {
    pub choices: Vec<WireChoice>,
}

#[derive(serde::Serialize)]
pub struct WireChoice {
    pub delta: WireDelta,
}

#[derive(serde::Serialize, Default)]
pub struct WireDelta {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning_content: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_calls: Option<Vec<WireToolCall>>,
}

#[derive(serde::Serialize)]
pub struct WireToolCall {
    pub index: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub function: Option<WireFunction>,
}

#[derive(serde::Serialize)]
pub struct WireFunction {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub arguments: Option<String>,
}

impl WireChunk {
    fn content(text: String) -> Self {
        Self {
            choices: vec![WireChoice {
                delta: WireDelta {
                    content: Some(text),
                    ..WireDelta::default()
                },
            }],
        }
    }

    fn reasoning(text: String) -> Self {
        Self {
            choices: vec![WireChoice {
                delta: WireDelta {
                    reasoning_content: Some(text),
                    ..WireDelta::default()
                },
            }],
        }
    }
}

pub fn tool_chunk(index: u64, id: &str, name: &str, arguments: Option<&str>) -> String {
    let function = (!name.is_empty() || arguments.is_some()).then(|| WireFunction {
        name: (!name.is_empty()).then(|| name.to_string()),
        arguments: arguments.map(str::to_string),
    });
    serde_json::to_string(&WireChunk {
        choices: vec![WireChoice {
            delta: WireDelta {
                tool_calls: Some(vec![WireToolCall {
                    index,
                    id: (!id.is_empty()).then(|| id.to_string()),
                    function,
                }]),
                ..WireDelta::default()
            },
        }],
    })
    .unwrap_or_default()
}
