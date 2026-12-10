use anyhow::{Context, Result};
use base64::{engine::general_purpose::STANDARD as BASE64, Engine as Base64Engine};
use ri_sdk::config::ModelConfig;
use ri_sdk::content::{ContentBlock, ContentField};
use ri_sdk::extension::ToolContext;
use ri_sdk::message::MessageRole;
use ri_sdk::protocol::TokenUsage;
use ri_sdk::registry::ToolRegistry;

use crate::text::floor_char_boundary;
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use crate::{Attachment, EngineEvent};

use super::messages::{copy_attachments_into_workspace, validate_image_support};
use super::vision::{default_instruction, describe_image};

pub const MISSING_REASONING: &str = "[reasoning not recorded]";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReasoningPassback {
    NotRequired,
    Required,
}

impl ReasoningPassback {
    pub fn for_request(api_base: &str, thinking_enabled: bool, has_tools: bool) -> Self {
        let required = thinking_enabled
            && has_tools
            && crate::chatgpt_impl::request::uses_depseek_thinking_contract(api_base);
        if required {
            Self::Required
        } else {
            Self::NotRequired
        }
    }

    pub fn apply(self, messages: &mut [crate::api_types::ChatMessage]) {
        if self != Self::Required {
            return;
        }
        for message in messages {
            let missing = message
                .reasoning_content
                .as_deref()
                .is_none_or(|reasoning| reasoning.is_empty());
            if message.role == ri_sdk::message::MessageRole::Assistant && missing {
                message.reasoning_content = Some(MISSING_REASONING.to_string());
            }
        }
    }
}

fn is_empty_assistant(message: &ri_sdk::session::ChatMessageWrapper) -> bool {
    message.role == ri_sdk::message::MessageRole::Assistant
        && !message
            .content
            .as_deref()
            .is_some_and(|content| !content.trim().is_empty())
        && !message
            .content_blocks
            .as_ref()
            .is_some_and(|blocks| !blocks.is_empty())
        && !message
            .tool_calls
            .as_ref()
            .is_some_and(|calls| !calls.is_empty())
        && !message
            .reasoning
            .as_deref()
            .is_some_and(|reasoning| !reasoning.trim().is_empty())
}

pub struct EngineCtx<'a> {
    pub tool_registry: &'a ToolRegistry,
    pub model_config: &'a ModelConfig,
    pub http_client: &'a reqwest::Client,
}

pub struct RequestTarget<'a> {
    pub api_base: &'a str,
    pub api_key: Option<&'a str>,
    pub model_override: Option<&'a str>,
    pub session_id: Option<&'a str>,
}

impl EngineCtx<'_> {
    pub async fn build_user_content(
        &self,
        prompt: &str,
        attachments: Option<&[Attachment]>,
        supports_vision: bool,
    ) -> Result<ContentField> {
        let image_attachments: Vec<&Attachment> = attachments
            .map(|a| a.iter().filter(|x| x.mime.starts_with("image/")).collect())
            .unwrap_or_default();
        validate_image_support(
            !image_attachments.is_empty(),
            supports_vision,
            self.model_config.vision_describer.is_some(),
        )?;
        if supports_vision && !image_attachments.is_empty() {
            let mut blocks: Vec<ContentBlock> = vec![ContentBlock::text(prompt)];
            for a in &image_attachments {
                let data_url: std::sync::Arc<str> = match &a.data_url {
                    Some(url) => url.clone(),
                    None => {
                        let bytes = std::fs::read(&a.path).with_context(|| {
                            format!(
                                "Cannot read image attachment {}. Upload it again and retry.",
                                a.name
                            )
                        })?;
                        let data = BASE64.encode(&bytes);
                        std::sync::Arc::from(format!("data:{};base64,{}", a.mime, data).as_str())
                    }
                };
                blocks.push(ContentBlock::image_url_named(
                    &*data_url,
                    Some("high".to_string()),
                    &a.name,
                ));
            }
            return Ok(ContentField::from_blocks(blocks));
        }
        if !image_attachments.is_empty() {
            if let Some(describer_cfg) = &self.model_config.vision_describer {
                let descriptions: Vec<(String, String)> =
                    futures::future::try_join_all(image_attachments.iter().map(|a| async move {
                        let description = describe_image(
                            self.http_client,
                            describer_cfg,
                            &a.path,
                            &a.mime,
                            default_instruction(),
                        )
                        .await
                        .with_context(|| {
                            format!("Could not describe image attachment {}", a.name)
                        })?;
                        if description.trim().is_empty() {
                            anyhow::bail!("Image describer returned no description for {}", a.name);
                        }
                        Ok::<_, anyhow::Error>((a.name.clone(), description))
                    }))
                    .await?;
                let mut enriched = "[Image descriptions]\n".to_string();
                for (name, desc) in &descriptions {
                    let desc_preview = if desc.len() > 500 {
                        let mut end = 500;
                        while !desc.is_char_boundary(end) {
                            end -= 1;
                        }
                        format!("{}…", &desc[..end])
                    } else {
                        desc.clone()
                    };
                    enriched.push_str(&format!("[Image: {}]\n{}\n\n", name, desc_preview));
                }
                enriched.push_str(prompt);
                return Ok(ContentField::text(enriched));
            }
        }
        Ok(ContentField::text(prompt))
    }

    pub fn build_initial_messages(
        &self,
        system_prompt: String,
        compacted_summary: Option<String>,
        history: Vec<ri_sdk::session::ChatMessageWrapper>,
        supports_vision: bool,
        reasoning_passback: ReasoningPassback,
    ) -> Vec<crate::api_types::ChatMessage> {
        let mut messages: Vec<crate::api_types::ChatMessage> =
            vec![crate::api_types::ChatMessage {
                role: MessageRole::System,
                content: ContentField::text(system_prompt),
                tool_calls: None,
                tool_call_id: None,
                reasoning_content: None,
            }];
        if let Some(summary) = compacted_summary {
            messages.push(crate::compaction::summary_message(&summary));
        }
        let processed_history = sanitize_tool_history(history);
        for msg in &processed_history {
            let tool_calls: Option<Vec<crate::api_types::ToolCall>> =
                msg.tool_calls.as_ref().map(|calls| {
                    calls
                        .iter()
                        .map(|tc| crate::api_types::ToolCall {
                            id: tc.id.clone(),
                            call_type: "function".into(),
                            function: crate::api_types::FunctionCall {
                                name: tc.name.clone(),
                                arguments: tc.arguments.clone(),
                            },
                        })
                        .collect()
                });
            let content = {
                let blocks = msg.content_blocks.clone().map(|blocks| {
                    let mut blocks: Vec<ContentBlock> = blocks
                        .into_iter()
                        .map(|b| match b {
                            ContentBlock::ImageUrl { mut image_url } => {
                                image_url.name = None;
                                ContentBlock::ImageUrl { image_url }
                            }
                            other => other,
                        })
                        .collect();
                    if !supports_vision {
                        blocks.retain(|b| !matches!(b, ContentBlock::ImageUrl { .. }));
                    }
                    blocks
                });
                blocks
                    .filter(|b| !b.is_empty())
                    .map(ContentField::from_blocks)
                    .unwrap_or_else(|| ContentField::text(msg.content.clone().unwrap_or_default()))
            };
            messages.push(crate::api_types::ChatMessage {
                role: msg.role,
                content,
                tool_calls,
                tool_call_id: msg.tool_call_id.clone(),
                reasoning_content: msg.reasoning.as_ref().filter(|r| !r.is_empty()).cloned(),
            });
        }
        reasoning_passback.apply(&mut messages);
        messages
    }

    pub fn prepare_tool_context(
        &self,
        working_dir: &Path,
        attachments: Option<&[Attachment]>,
        event_tx: &tokio::sync::mpsc::UnboundedSender<EngineEvent>,
        target: RequestTarget<'_>,
    ) -> Result<ToolContext> {
        let workspace = fs::canonicalize(working_dir).with_context(|| {
            format!("Cannot establish workspace root: {}", working_dir.display())
        })?;
        if let Some(attachments) = attachments {
            copy_attachments_into_workspace(attachments, &workspace)?;
        }
        let mut tool_context = ToolContext {
            working_dir: workspace,
            ..ToolContext::default()
        };
        tool_context.engine_event_tx = Some(event_tx.clone());
        tool_context.provider_api_url = Some(target.api_base.to_string());
        tool_context.provider_api_key = target.api_key.map(str::to_string);
        tool_context.provider_model = target
            .model_override
            .map(str::to_string)
            .or(Some(self.model_config.model.clone()));
        tool_context.session_id = target.session_id.map(str::to_string);
        Ok(tool_context)
    }

    pub fn build_openai_tools(&self) -> Vec<crate::api_types::ToolDefinition> {
        self.tool_registry
            .manifests()
            .into_iter()
            .map(|manifest| crate::api_types::ToolDefinition {
                tool_type: "function".into(),
                function: crate::api_types::ToolFunctionDef {
                    name: manifest.name,
                    description: manifest.description,
                    parameters: manifest.parameters,
                },
            })
            .collect()
    }
}

pub fn apply_stream_chunk(
    delta: &crate::streaming_types::DeltaContent,
    accumulated_reasoning: &mut String,
    accumulated_content: &mut String,
    tool_calls_buffer: &mut Vec<crate::tool_call_buffer::ToolCallBuffer>,
    prev_artifact_content_len: &mut std::collections::HashMap<usize, usize>,
    event_tx: &tokio::sync::mpsc::UnboundedSender<EngineEvent>,
) -> std::result::Result<(), crate::tool_call_buffer::ToolStreamError> {
    apply_text_delta(
        accumulated_reasoning,
        delta.reasoning_content.as_deref(),
        true,
        event_tx,
    );
    apply_text_delta(
        accumulated_content,
        delta.content.as_deref(),
        false,
        event_tx,
    );

    if let Some(tool_calls_delta) = delta.tool_calls.as_ref() {
        for tc_delta in tool_calls_delta {
            let index =
                crate::tool_call_buffer::ToolCallIndex::parse(tc_delta.index.unwrap_or(0))?.get();
            let retained: usize = tool_calls_buffer
                .iter()
                .map(|call| call.id.len() + call.fn_name.len() + call.fn_args.len())
                .sum();
            let incoming = tc_delta.id.as_ref().map_or(0, String::len)
                + tc_delta.function.as_ref().map_or(0, |f| {
                    f.name.as_ref().map_or(0, String::len)
                        + f.arguments.as_ref().map_or(0, String::len)
                });
            if incoming > crate::tool_call_buffer::MAX_TOOL_BYTES.saturating_sub(retained) {
                return Err(crate::tool_call_buffer::ToolStreamError::DataTooLarge);
            }

            while tool_calls_buffer.len() <= index {
                tool_calls_buffer.push(crate::tool_call_buffer::ToolCallBuffer::new());
            }

            if let Some(tc) = tool_calls_buffer.get_mut(index) {
                if let Some(id) = tc_delta.id.as_deref() {
                    tc.id = id.to_string();
                }
                if let Some(name) = tc_delta.function.as_ref().and_then(|f| f.name.as_deref()) {
                    tc.fn_name = name.to_string();
                }
                if let Some(args) = tc_delta
                    .function
                    .as_ref()
                    .and_then(|f| f.arguments.as_deref())
                {
                    tc.fn_args.push_str(args);

                    if tc.fn_name == "artifact" {
                        if let Some(content) = extract_artifact_content(&tc.fn_args) {
                            let prev_len = prev_artifact_content_len.entry(index).or_insert(0);
                            let start = floor_char_boundary(&content, *prev_len);
                            if content.len() > start {
                                let delta = content[start..].to_string();
                                *prev_len = content.len();
                                let call_id = tc.id.clone();
                                let _ = event_tx.send(EngineEvent::ToolTextDelta {
                                    call_id: if call_id.is_empty() {
                                        "pending".to_string()
                                    } else {
                                        call_id.clone()
                                    },
                                    tool_name: "artifact".to_string(),
                                    delta,
                                });
                            }
                        }
                    }
                }
            }
        }
    }
    Ok(())
}

pub fn apply_text_delta(
    accumulated: &mut String,
    text: Option<&str>,
    reasoning: bool,
    event_tx: &tokio::sync::mpsc::UnboundedSender<EngineEvent>,
) {
    let Some(text) = text else { return };
    let delta = crate::text::normalize_stream_chunk(accumulated, text);
    if delta.is_empty() {
        return;
    }
    accumulated.push_str(&delta);
    let event = if reasoning {
        EngineEvent::ReasoningChunk { content: delta }
    } else {
        EngineEvent::Chunk { content: delta }
    };
    let _ = event_tx.send(event);
}

pub fn emit_final_assistant(
    messages: &mut Vec<crate::api_types::ChatMessage>,
    event_tx: &tokio::sync::mpsc::UnboundedSender<EngineEvent>,
    content: &str,
    reasoning: &str,
) {
    messages.push(crate::api_types::ChatMessage {
        role: MessageRole::Assistant,
        content: ContentField::text(content),
        tool_calls: None,
        tool_call_id: None,
        reasoning_content: (!reasoning.is_empty()).then(|| reasoning.to_string()),
    });
    let _ = event_tx.send(EngineEvent::AssistantMessage {
        content: (!content.is_empty()).then(|| content.to_string()),
        reasoning: (!reasoning.is_empty()).then(|| reasoning.to_string()),
        tool_calls: None,
    });
}

pub fn emit_interaction_complete(
    event_tx: &tokio::sync::mpsc::UnboundedSender<EngineEvent>,
    usage: TokenUsage,
    model: String,
    provider: Option<String>,
    session_id: Option<String>,
) {
    let _ = event_tx.send(EngineEvent::InteractionComplete {
        usage,
        model,
        provider,
        session_id,
    });
}

pub fn sanitize_tool_history(
    history: Vec<ri_sdk::session::ChatMessageWrapper>,
) -> Vec<ri_sdk::session::ChatMessageWrapper> {
    let mut sanitized = Vec::with_capacity(history.len());
    let mut index = 0;

    while index < history.len() {
        let message = &history[index];

        if is_empty_assistant(message) || message.role == MessageRole::Tool {
            index += 1;
            continue;
        }

        let Some(tool_calls) = message
            .tool_calls
            .as_ref()
            .filter(|calls| !calls.is_empty())
        else {
            sanitized.push(message.clone());
            index += 1;
            continue;
        };

        let expected_ids = tool_calls
            .iter()
            .map(|call| call.id.as_str())
            .collect::<BTreeSet<_>>();
        let mut matched_ids = BTreeSet::new();
        let mut results = Vec::new();
        let mut next = index + 1;

        while next < history.len() && history[next].role == MessageRole::Tool {
            if let Some(call_id) = history[next].tool_call_id.as_deref() {
                if expected_ids.contains(call_id) && matched_ids.insert(call_id) {
                    results.push(history[next].clone());
                }
            }
            next += 1;
        }

        if matched_ids.len() == expected_ids.len() {
            sanitized.push(message.clone());
            sanitized.extend(results);
        } else if message
            .content
            .as_deref()
            .is_some_and(|content| !content.trim().is_empty())
        {
            let mut text_only = message.clone();
            text_only.tool_calls = None;
            sanitized.push(text_only);
        }

        index = next;
    }

    sanitized
}

pub fn extract_artifact_content(args: &str) -> Option<String> {
    #[derive(serde::Deserialize)]
    struct ArtifactArgs {
        #[serde(default)]
        content: Option<String>,
    }

    serde_json::from_str::<ArtifactArgs>(args)
        .ok()
        .and_then(|args| args.content)
        .filter(|content| !content.is_empty())
}

#[cfg(test)]
mod reasoning_passback_tests {
    use super::*;
    use ri_sdk::config::ModelConfig;
    use ri_sdk::message::MessageRole;
    use ri_sdk::registry::ToolRegistry;
    use ri_sdk::session::ChatMessageWrapper;

    fn context_messages(
        history: Vec<ChatMessageWrapper>,
        passback: ReasoningPassback,
    ) -> Vec<crate::api_types::ChatMessage> {
        let registry = ToolRegistry::new();
        let config = ModelConfig::default();
        let client = reqwest::Client::builder()
            .no_proxy()
            .build()
            .expect("test http client");
        let ctx = EngineCtx {
            tool_registry: &registry,
            model_config: &config,
            http_client: &client,
        };
        ctx.build_initial_messages("persona".to_string(), None, history, false, passback)
    }

    fn mixed_history() -> Vec<ChatMessageWrapper> {
        vec![
            ChatMessageWrapper::user("first"),
            ChatMessageWrapper::assistant("looked it up"),
            ChatMessageWrapper::user("second"),
        ]
    }

    #[test]
    fn only_a_tooled_thinking_request_on_the_deepseek_host_needs_passback() {
        let deepseek = "https://api.deepseek.com/v1";
        assert_eq!(
            ReasoningPassback::for_request(deepseek, true, true),
            ReasoningPassback::Required
        );
        assert_eq!(
            ReasoningPassback::for_request(deepseek, false, true),
            ReasoningPassback::NotRequired
        );
        assert_eq!(
            ReasoningPassback::for_request(deepseek, true, false),
            ReasoningPassback::NotRequired
        );
        assert_eq!(
            ReasoningPassback::for_request("https://api.deepseek.com.example/v1", true, true),
            ReasoningPassback::NotRequired
        );
        assert_eq!(
            ReasoningPassback::for_request("https://api.openai.com/v1", true, true),
            ReasoningPassback::NotRequired
        );
    }

    #[test]
    fn a_reasoning_less_assistant_turn_is_backfilled_when_passback_is_required() {
        let messages = context_messages(mixed_history(), ReasoningPassback::Required);
        let assistant = messages
            .iter()
            .find(|message| message.role == MessageRole::Assistant)
            .expect("the assistant turn must survive replay");
        assert_eq!(
            assistant.reasoning_content.as_deref(),
            Some(MISSING_REASONING)
        );
        let wire = serde_json::to_string(assistant).expect("assistant message serializes");
        assert!(
            wire.contains(r#""reasoning_content":"[reasoning not recorded]""#),
            "{wire}"
        );
    }

    #[test]
    fn reasoning_is_not_invented_when_the_request_does_not_require_it() {
        let messages = context_messages(mixed_history(), ReasoningPassback::NotRequired);
        let assistant = messages
            .iter()
            .find(|message| message.role == MessageRole::Assistant)
            .expect("the assistant turn must survive replay");
        assert_eq!(assistant.reasoning_content, None);
        let wire = serde_json::to_string(assistant).expect("assistant message serializes");
        assert!(!wire.contains("reasoning_content"), "{wire}");
    }

    #[test]
    fn recorded_reasoning_is_replayed_instead_of_the_placeholder() {
        let history = vec![
            ChatMessageWrapper::user("first"),
            ChatMessageWrapper::assistant_with_reasoning("done", "weighed the options"),
        ];
        let messages = context_messages(history, ReasoningPassback::Required);
        let assistant = messages
            .iter()
            .find(|message| message.role == MessageRole::Assistant)
            .expect("the assistant turn must survive replay");
        assert_eq!(
            assistant.reasoning_content.as_deref(),
            Some("weighed the options")
        );
    }

    #[test]
    fn an_assistant_turn_with_nothing_in_it_is_left_out_of_the_model_context() {
        let history = vec![
            ChatMessageWrapper::user("first"),
            ChatMessageWrapper::assistant(""),
            ChatMessageWrapper::user("second"),
        ];
        let messages = context_messages(history, ReasoningPassback::Required);
        assert!(
            messages
                .iter()
                .all(|message| message.role != MessageRole::Assistant),
            "{messages:?}"
        );
    }

    #[test]
    fn an_assistant_turn_holding_only_reasoning_is_kept() {
        let history = vec![
            ChatMessageWrapper::user("first"),
            ChatMessageWrapper::assistant_with_reasoning("", "thought better of it"),
        ];
        let messages = context_messages(history, ReasoningPassback::Required);
        let assistant = messages
            .iter()
            .find(|message| message.role == MessageRole::Assistant)
            .expect("a reasoning-only turn is not empty");
        assert_eq!(
            assistant.reasoning_content.as_deref(),
            Some("thought better of it")
        );
    }

    #[test]
    fn the_rule_also_covers_an_assistant_turn_built_during_the_same_turn() {
        let mut messages = vec![
            crate::api_types::ChatMessage {
                role: MessageRole::User,
                content: ContentField::text("run it"),
                tool_calls: None,
                tool_call_id: None,
                reasoning_content: None,
            },
            crate::api_types::ChatMessage {
                role: MessageRole::Assistant,
                content: ContentField::text(""),
                tool_calls: Some(vec![crate::api_types::ToolCall {
                    id: "call-1".into(),
                    call_type: "function".into(),
                    function: crate::api_types::FunctionCall {
                        name: "bash".into(),
                        arguments: "{}".into(),
                    },
                }]),
                tool_call_id: None,
                reasoning_content: None,
            },
            crate::api_types::ChatMessage {
                role: MessageRole::Tool,
                content: ContentField::text("ok"),
                tool_calls: None,
                tool_call_id: Some("call-1".into()),
                reasoning_content: None,
            },
        ];

        ReasoningPassback::Required.apply(&mut messages);

        assert_eq!(
            messages[1].reasoning_content.as_deref(),
            Some(MISSING_REASONING)
        );
        assert_eq!(messages[0].reasoning_content, None);
        assert_eq!(messages[2].reasoning_content, None);
    }

    #[test]
    fn a_message_that_already_carries_reasoning_is_not_rewritten() {
        let mut messages = vec![crate::api_types::ChatMessage {
            role: MessageRole::Assistant,
            content: ContentField::text("done"),
            tool_calls: None,
            tool_call_id: None,
            reasoning_content: Some("weighed it".into()),
        }];

        ReasoningPassback::Required.apply(&mut messages);

        assert_eq!(messages[0].reasoning_content.as_deref(), Some("weighed it"));
    }
}
