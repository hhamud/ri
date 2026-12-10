use crate::api_types::ChatCompletionRequest;
use crate::chatgpt_impl::chatgpt::ChatGptSession;
use anyhow::Result;
use futures::{Stream, StreamExt};
use std::pin::Pin;

pub type ProviderFrames =
    Pin<Box<dyn Stream<Item = std::io::Result<bytes::Bytes>> + Send + 'static>>;

pub struct ProviderReply {
    pub chatgpt: Option<ChatGptSession>,
    pub frames: ProviderFrames,
}

pub struct ChatTarget<'a> {
    pub api_base: &'a str,
    pub api_key: Option<&'a str>,
    pub chatgpt_origin: Option<&'a str>,
}

#[async_trait::async_trait]
pub(crate) trait ChatTransport: Send + Sync {
    async fn send(
        &self,
        target: ChatTarget<'_>,
        body: &ChatCompletionRequest,
        event_tx: &tokio::sync::mpsc::UnboundedSender<crate::EngineEvent>,
        cancel_token: &tokio_util::sync::CancellationToken,
    ) -> Result<ProviderReply>;
}

pub(crate) struct HttpTransport {
    pub(crate) client: reqwest::Client,
}

#[async_trait::async_trait]
impl ChatTransport for HttpTransport {
    async fn send(
        &self,
        target: ChatTarget<'_>,
        body: &ChatCompletionRequest,
        event_tx: &tokio::sync::mpsc::UnboundedSender<crate::EngineEvent>,
        cancel_token: &tokio_util::sync::CancellationToken,
    ) -> Result<ProviderReply> {
        let (chatgpt, response) = crate::chatgpt_impl::request::send_chat_request(
            &self.client,
            target.api_base,
            target.api_key,
            target.chatgpt_origin,
            body,
            event_tx,
            cancel_token,
        )
        .await?;
        Ok(ProviderReply {
            chatgpt,
            frames: Box::pin(
                response
                    .bytes_stream()
                    .map(|chunk| chunk.map_err(std::io::Error::other)),
            ),
        })
    }
}
