//! Tool-free completion through the same provider transport as agent runs.

use futures::{StreamExt, TryStreamExt};
use ri_sdk::protocol::rpc::{FinishReason, Usage};
use ri_sdk::{content::ContentField, message::MessageRole};
use serde::Deserialize;
use tokio_util::sync::CancellationToken;

use crate::{
    api_types::{ChatCompletionRequest, ChatMessage},
    Engine,
};

const OUTPUT_LIMIT: usize = 1024 * 1024;

pub struct CompletionRequest {
    pub system: String,
    pub user: String,
    pub max_output_tokens: Option<u32>,
    pub thinking: Option<ri_sdk::ThinkingLevel>,
}

pub struct CompletionOutput {
    pub text: String,
    pub usage: Option<Usage>,
    pub finish_reason: FinishReason,
}

#[derive(Debug, thiserror::Error)]
pub enum CompletionError {
    #[error("Completion cancelled")]
    Cancelled,
    #[error("Provider completion failed")]
    Provider(#[source] anyhow::Error),
    #[error("Provider stream ended without a terminal completion")]
    IncompleteStream,
    #[error("Provider returned no assistant text")]
    Empty,
    #[error("Provider completion exceeded the output capture limit")]
    OutputLimit,
    #[error("Provider usage exceeds the supported token range")]
    UsageRange,
}

impl Engine {
    pub async fn complete(
        &self,
        request: CompletionRequest,
        cancel: &CancellationToken,
    ) -> Result<CompletionOutput, CompletionError> {
        let messages = [
            (MessageRole::System, request.system),
            (MessageRole::User, request.user),
        ]
        .into_iter()
        .map(|(role, text)| ChatMessage {
            role,
            content: ContentField::text(text),
            tool_calls: None,
            tool_call_id: None,
            reasoning_content: None,
        })
        .collect();
        let body = ChatCompletionRequest {
            model: self.model_config.model.clone(),
            messages,
            tools: None,
            tool_choice: None,
            parallel_tool_calls: None,
            max_tokens: request.max_output_tokens.or(self.model_config.max_tokens),
            temperature: self.model_config.temperature.map(f64::from),
            reasoning_effort: request
                .thinking
                .and_then(|level| level.reasoning_effort_for_model(&self.model_config.model))
                .map(str::to_owned),
            stream: Some(true),
        };
        // Only the bounded connection-retry policy writes to this channel;
        // completion text is consumed directly below, not queued as events.
        let (event_tx, _event_rx) = tokio::sync::mpsc::unbounded_channel();
        let sent = crate::chatgpt_impl::request::send_chat_request(
            &self.http_client,
            &self.model_config.api_url,
            self.model_config.api_key.as_deref(),
            self.model_config.chatgpt_origin.as_deref(),
            &body,
            &event_tx,
            cancel,
        );
        let (chatgpt, response) = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(CompletionError::Cancelled),
            result = sent => result.map_err(CompletionError::Provider)?,
        };
        let stream = response.bytes_stream().map_err(std::io::Error::other);
        let events = ri_sdk::api::sse::decode(tokio_util::io::StreamReader::new(stream));
        futures::pin_mut!(events);
        let mut codex = crate::chatgpt_impl::CodexStream::new();
        let mut text = String::new();
        let mut usage = None;
        let mut finish = None;
        loop {
            let next = tokio::select! {
                biased;
                _ = cancel.cancelled() => return Err(CompletionError::Cancelled),
                next = events.next() => next,
            };
            let Some(event) = next else { break };
            let event = event.map_err(|error| CompletionError::Provider(error.into()))?;
            if chatgpt.is_some() {
                let envelope: CodexEnvelope = serde_json::from_str(&event)
                    .map_err(|error| CompletionError::Provider(error.into()))?;
                match envelope.kind.as_str() {
                    "response.completed" | "response.incomplete" => {
                        let response =
                            envelope.response.ok_or(CompletionError::IncompleteStream)?;
                        finish = Some(match response.status.as_deref() {
                            Some("completed") => FinishReason::Stop,
                            Some("incomplete") => match response
                                .incomplete_details
                                .as_ref()
                                .map(|d| d.reason.as_str())
                            {
                                Some("max_output_tokens") => FinishReason::Length,
                                Some("content_filter") => FinishReason::ContentFilter,
                                Some(other) => FinishReason::Other(other.to_string()),
                                None => return Err(CompletionError::IncompleteStream),
                            },
                            _ => return Err(CompletionError::IncompleteStream),
                        });
                        if let Some(tokens) = response.usage {
                            usage = Some(tokens.usage()?);
                        }
                    }
                    "response.failed" | "error" => {
                        return Err(CompletionError::Provider(anyhow::anyhow!(
                            "Provider reported a failed response"
                        )))
                    }
                    _ => {}
                }
            }
            let data = if chatgpt.is_some() {
                codex.push(&event)
            } else {
                Some(event)
            };
            let Some(data) = data else { continue };
            let chunk: CompletionChunk = serde_json::from_str(&data)
                .map_err(|error| CompletionError::Provider(error.into()))?;
            if let Some(tokens) = chunk.usage {
                usage = Some(usage_from_chat(tokens)?);
            }
            if let Some(choice) = chunk
                .choices
                .into_iter()
                .find(|choice| choice.index.unwrap_or(0) == 0)
            {
                if choice.delta.tool_calls.is_some() {
                    return Err(CompletionError::Provider(anyhow::anyhow!(
                        "Tool calls are not allowed in a completion"
                    )));
                }
                if let Some(content) = choice.delta.content {
                    if text.len().saturating_add(content.len()) > OUTPUT_LIMIT {
                        return Err(CompletionError::OutputLimit);
                    }
                    text.push_str(&content);
                }
                if let Some(reason) = choice.finish_reason {
                    finish = Some(match reason.as_str() {
                        "stop" => FinishReason::Stop,
                        "length" => FinishReason::Length,
                        "content_filter" => FinishReason::ContentFilter,
                        _ => FinishReason::Other(reason),
                    });
                }
            }
        }
        let finish_reason = finish.ok_or(CompletionError::IncompleteStream)?;
        if text.trim().is_empty() && finish_reason == FinishReason::Stop {
            return Err(CompletionError::Empty);
        }
        Ok(CompletionOutput {
            text,
            usage,
            finish_reason,
        })
    }
}

#[derive(Deserialize)]
struct CompletionChunk {
    #[serde(default)]
    choices: Vec<CompletionChoice>,
    usage: Option<crate::streaming_types::UsageInfo>,
}

#[derive(Deserialize)]
struct CompletionChoice {
    index: Option<u64>,
    #[serde(default)]
    delta: crate::streaming_types::DeltaContent,
    finish_reason: Option<String>,
}

#[derive(Deserialize)]
struct CodexEnvelope {
    #[serde(rename = "type")]
    kind: String,
    response: Option<CodexResponse>,
}

#[derive(Deserialize)]
struct CodexResponse {
    status: Option<String>,
    incomplete_details: Option<IncompleteDetails>,
    usage: Option<CodexUsage>,
}

#[derive(Deserialize)]
struct IncompleteDetails {
    reason: String,
}

#[derive(Deserialize)]
struct CodexUsage {
    input_tokens: u64,
    output_tokens: u64,
    total_tokens: u64,
    input_tokens_details: Option<CachedTokens>,
}

#[derive(Deserialize)]
struct CachedTokens {
    cached_tokens: u64,
}

fn tokens(value: u64) -> Result<u32, CompletionError> {
    u32::try_from(value).map_err(|_| CompletionError::UsageRange)
}

impl CodexUsage {
    fn usage(self) -> Result<Usage, CompletionError> {
        let prompt_tokens = tokens(self.input_tokens)?;
        let cache_hit_tokens = tokens(
            self.input_tokens_details
                .map_or(0, |details| details.cached_tokens),
        )?;
        Ok(Usage {
            prompt_tokens,
            completion_tokens: tokens(self.output_tokens)?,
            total_tokens: tokens(self.total_tokens)?,
            cache_hit_tokens,
            cache_miss_tokens: prompt_tokens.saturating_sub(cache_hit_tokens),
        })
    }
}

fn usage_from_chat(info: crate::streaming_types::UsageInfo) -> Result<Usage, CompletionError> {
    let prompt_tokens = tokens(info.prompt_tokens.unwrap_or(0))?;
    let completion_tokens = tokens(info.completion_tokens.unwrap_or(0))?;
    let cache_hit_tokens = tokens(
        info.prompt_cache_hit_tokens
            .or_else(|| {
                info.prompt_tokens_details
                    .as_ref()
                    .and_then(|details| details.cached_tokens)
            })
            .unwrap_or(0),
    )?;
    Ok(Usage {
        prompt_tokens,
        completion_tokens,
        total_tokens: match info.total_tokens {
            Some(total) => tokens(total)?,
            None => prompt_tokens
                .checked_add(completion_tokens)
                .ok_or(CompletionError::UsageRange)?,
        },
        cache_hit_tokens,
        cache_miss_tokens: match info.prompt_cache_miss_tokens {
            Some(miss) => tokens(miss)?,
            None => prompt_tokens.saturating_sub(cache_hit_tokens),
        },
    })
}
