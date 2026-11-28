//! HTTP client for local or OpenAI-compatible chat providers

use super::models::*;
use anyhow::Result;
use futures::StreamExt;
use reqwest::header::{AUTHORIZATION, CONTENT_TYPE};
use reqwest::Client as HttpClient;
use std::pin::Pin;
use std::time::Duration;

/// API client
#[derive(Debug, Clone)]
pub struct Client {
    api_key: Option<String>,
    base_url: String,
    http_client: HttpClient,
    model: String,
}

/// Builder for API client
#[derive(Debug, Clone)]
pub struct ClientBuilder {
    api_key: Option<String>,
    base_url: Option<String>,
    model: Option<String>,
    timeout: Option<Duration>,
}

impl Default for ClientBuilder {
    fn default() -> Self {
        Self::new()
    }
}

impl ClientBuilder {
    pub fn new() -> Self {
        Self {
            api_key: None,
            base_url: None,
            model: None,
            timeout: None,
        }
    }

    pub fn with_api_key(mut self, api_key: impl Into<String>) -> Self {
        self.api_key = Some(api_key.into());
        self
    }

    pub fn with_base_url(mut self, base_url: impl Into<String>) -> Self {
        self.base_url = Some(base_url.into());
        self
    }

    pub fn with_model(mut self, model: impl Into<String>) -> Self {
        self.model = Some(model.into());
        self
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = Some(timeout);
        self
    }

    pub fn build(self) -> Result<Client> {
        let api_key = self.api_key;

        let base_url = self
            .base_url
            .unwrap_or_else(|| "https://api.deepseek.com/v1".to_string());

        let model = self
            .model
            .unwrap_or_else(|| "deepseek-v4-flash".to_string());

        let timeout = self.timeout.unwrap_or(Duration::from_secs(120));

        let builder = crate::transport::provider_client(timeout);
        // Sandboxed tests cannot query macOS SystemConfiguration.
        #[cfg(test)]
        let builder = builder.no_proxy();
        let http_client = builder.build()?;

        Ok(Client {
            api_key,
            base_url,
            http_client,
            model,
        })
    }
}

impl Client {
    /// Create a new client with API key from environment
    pub fn from_env() -> Result<Self> {
        ClientBuilder::new().build()
    }

    /// Create a new client builder
    pub fn builder() -> ClientBuilder {
        ClientBuilder::new()
    }

    /// Stream chat completion with automatic retry on transient failures
    pub async fn stream_chat_completion(
        &self,
        messages: Vec<ChatMessage>,
        tools: Option<Vec<ToolDefinition>>,
    ) -> Result<Pin<Box<dyn futures::Stream<Item = Result<DeltaMessage>> + Send>>> {
        self.stream_chat_completion_with_retry(
            messages,
            tools,
            crate::error::RetryConfig::default(),
        )
        .await
    }

    /// Stream chat completion with configurable retry behavior
    pub async fn stream_chat_completion_with_retry(
        &self,
        messages: Vec<ChatMessage>,
        tools: Option<Vec<ToolDefinition>>,
        retry_config: crate::error::RetryConfig,
    ) -> Result<Pin<Box<dyn futures::Stream<Item = Result<DeltaMessage>> + Send>>> {
        let tool_choice = if tools.is_some() {
            Some("auto".to_string())
        } else {
            None
        };

        let request = ChatCompletionRequest {
            model: self.model.clone(),
            messages: messages.clone(),
            tools: tools.clone(),
            tool_choice,
            reasoning_effort: None,
            stream: true,
        };

        log::debug!(
            "chat completion request: model={}, messages={}, tools={}",
            request.model,
            request.messages.len(),
            request.tools.as_ref().map_or(0, Vec::len)
        );

        // Use retry logic for the initial connection
        let response = crate::error::with_retry(&retry_config, || async {
            let mut request_builder = self
                .http_client
                .post(format!("{}/chat/completions", self.base_url))
                .header(CONTENT_TYPE, "application/json");
            if let Some(api_key) = self.api_key.as_deref().filter(|key| !key.is_empty()) {
                request_builder =
                    request_builder.header(AUTHORIZATION, format!("Bearer {}", api_key));
            }
            let result = request_builder.json(&request).send().await;

            match result {
                Ok(resp) => {
                    if !resp.status().is_success() {
                        let status = resp.status();
                        let error_text = resp.text().await.unwrap_or_default();
                        Err(anyhow::anyhow!("API error ({}): {}", status, error_text))
                    } else {
                        Ok(resp)
                    }
                }
                Err(e) => Err(anyhow::anyhow!("Request failed: {}", e)),
            }
        })
        .await?;

        let input = response
            .bytes_stream()
            .map(|chunk| chunk.map_err(std::io::Error::other));
        let events = super::sse::decode(tokio_util::io::StreamReader::new(input));
        // One transport read can contain zero or many events. Parse each event
        // independently, and stop on failure rather than synthesizing a delta.
        let mapped = futures::stream::try_unfold(Box::pin(events), |mut events| async move {
            loop {
                let Some(event) = events.next().await else {
                    return Ok(None);
                };
                let response: ChatCompletionResponse = serde_json::from_str(&event?)?;
                if let Some(delta) = response
                    .choices
                    .into_iter()
                    .next()
                    .and_then(|choice| choice.delta)
                {
                    return Ok::<_, anyhow::Error>(Some((delta, events)));
                }
            }
        });

        Ok(Box::pin(mapped))
    }

    /// Run a non-streaming chat completion and return the assistant content.
    pub async fn chat_completion(&self, messages: Vec<ChatMessage>) -> Result<String> {
        let request = ChatCompletionRequest {
            model: self.model.clone(),
            messages,
            tools: None,
            tool_choice: None,
            reasoning_effort: None,
            stream: false,
        };

        let mut request_builder = self
            .http_client
            .post(format!("{}/chat/completions", self.base_url))
            .header(CONTENT_TYPE, "application/json");

        if let Some(api_key) = self.api_key.as_deref().filter(|key| !key.is_empty()) {
            request_builder = request_builder.header(AUTHORIZATION, format!("Bearer {}", api_key));
        }

        let response = request_builder.json(&request).send().await?;
        if !response.status().is_success() {
            let status = response.status();
            let error_text = response.text().await.unwrap_or_default();
            return Err(anyhow::anyhow!("API error ({}): {}", status, error_text));
        }

        let response: ChatCompletionResponse = response.json().await?;
        let content = response
            .choices
            .into_iter()
            .next()
            .and_then(|choice| choice.message)
            .map(|message| message.content)
            .filter(|content| !content.trim().is_empty())
            .ok_or_else(|| anyhow::anyhow!("Chat completion returned no assistant content"))?;

        Ok(content)
    }

    /// Get model name
    pub fn model(&self) -> &str {
        &self.model
    }

    /// List available models from the configured provider.
    pub async fn list_models(&self) -> Result<Vec<ModelDescriptor>> {
        let response = self
            .http_client
            .get(format!("{}/models", self.base_url.trim_end_matches('/')))
            .header(CONTENT_TYPE, "application/json");

        let response = if let Some(api_key) = self.api_key.as_deref().filter(|key| !key.is_empty())
        {
            response
                .header(AUTHORIZATION, format!("Bearer {}", api_key))
                .send()
                .await?
        } else {
            response.send().await?
        };

        if !response.status().is_success() {
            let status = response.status();
            let error_text = response.text().await.unwrap_or_default();
            return Err(anyhow::anyhow!(
                "API error while listing models ({}): {}",
                status,
                error_text
            ));
        }

        let models: ModelsResponse = response.json().await?;
        Ok(models.data)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_client_builder_new() {
        let _builder = ClientBuilder::new();
    }

    #[test]
    fn test_client_builder_with_api_key() {
        // Build with explicit key
        let client = ClientBuilder::new().with_api_key("test-key").build();

        assert!(client.is_ok());
        let client = client.unwrap();
        assert_eq!(client.model(), "deepseek-v4-flash");
    }

    #[test]
    fn test_client_builder_without_key_uses_local_defaults() {
        let result = ClientBuilder::new().build();
        assert!(result.is_ok());
        let client = result.unwrap();
        assert_eq!(client.model(), "deepseek-v4-flash");
    }

    #[test]
    fn test_client_builder_custom_options() {
        let client = ClientBuilder::new()
            .with_api_key("custom-key")
            .with_base_url("https://custom.api.com/v1")
            .with_model("custom-model")
            .with_timeout(Duration::from_secs(60))
            .build();

        assert!(client.is_ok());
        let client = client.unwrap();
        assert_eq!(client.model(), "custom-model");
    }
}
