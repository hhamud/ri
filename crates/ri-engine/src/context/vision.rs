//! Vision describer — converts images to text using a configurable
//! OpenAI-compatible vision model. Used when the active chat model cannot
//! natively see images, so text-only models still receive image context.

use anyhow::{Context, Result};
use base64::{engine::general_purpose::STANDARD as BASE64, Engine};
use ri_sdk::config::VisionDescriberConfig;

#[derive(serde::Serialize)]
struct ImageUrlBody {
    url: String,
    detail: String,
}

#[derive(serde::Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum BodyBlock {
    Text { text: String },
    ImageUrl { image_url: ImageUrlBody },
}

#[derive(serde::Serialize)]
struct ContentMessage {
    role: String,
    content: Vec<BodyBlock>,
}

#[derive(serde::Serialize)]
pub struct VisionRequest {
    model: String,
    messages: Vec<ContentMessage>,
    max_tokens: u32,
}

fn vision_request(model: &str, instruction: &str, url: String, max_tokens: u32) -> VisionRequest {
    VisionRequest {
        model: model.to_string(),
        messages: vec![ContentMessage {
            role: "user".to_string(),
            content: vec![
                BodyBlock::Text {
                    text: instruction.to_string(),
                },
                BodyBlock::ImageUrl {
                    image_url: ImageUrlBody {
                        url,
                        detail: "high".to_string(),
                    },
                },
            ],
        }],
        max_tokens,
    }
}

/// Describe a single image, returning a text description.
///
/// `image_path` must be a readable file; `mime` MUST be an image MIME type
/// (e.g. "image/png"). `instruction` is the prompt sent to the vision model.
pub async fn describe_image(
    client: &reqwest::Client,
    cfg: &VisionDescriberConfig,
    image_path: &std::path::Path,
    mime: &str,
    instruction: &str,
) -> Result<String> {
    let image_bytes = std::fs::read(image_path)
        .with_context(|| format!("Failed to read image: {}", image_path.display()))?;
    let data_url = format!("data:{};base64,{}", mime, BASE64.encode(&image_bytes));
    let body = vision_request(&cfg.model, instruction, data_url, cfg.max_tokens);

    let response = client
        .post(format!(
            "{}/chat/completions",
            cfg.api_url.trim_end_matches('/')
        ))
        .header("Content-Type", "application/json")
        .bearer_auth(cfg.api_key.as_deref().unwrap_or(""))
        .timeout(std::time::Duration::from_secs(cfg.timeout_secs))
        .json(&body)
        .send()
        .await
        .context("Failed to call vision describer API")?;

    if !response.status().is_success() {
        let status = response.status();
        let text = response.text().await.unwrap_or_default();
        anyhow::bail!("Vision describer API error ({}): {}", status, text);
    }

    #[derive(serde::Deserialize)]
    struct ChatResponse {
        choices: Vec<Choice>,
    }
    #[derive(serde::Deserialize)]
    struct Choice {
        message: Message,
    }
    #[derive(serde::Deserialize)]
    struct Message {
        content: String,
    }
    let parsed: ChatResponse = response
        .json()
        .await
        .context("Failed to parse vision describer response")?;
    parsed
        .choices
        .into_iter()
        .next()
        .map(|c| c.message.content)
        .ok_or_else(|| anyhow::anyhow!("Vision describer returned no choices"))
}

/// Default instruction used when describing user-attached images for
/// non-vision chat models.
pub fn default_instruction() -> &'static str {
    "Describe this image in thorough detail. Include all visible elements, text (transcribe verbatim), layout, colors, people, objects, and any relevant context that would help someone understand the image without seeing it."
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_serializes_with_image_url_and_text_blocks() {
        let body = build_request("gpt-4-vision", "Describe this image");
        let json = serde_json::to_string(&body).unwrap();
        assert!(
            json.contains(r#""image_url""#),
            "expected image_url in JSON: {}",
            json
        );
        assert!(
            json.contains(r#""type":"image_url""#),
            "expected type:image_url in JSON: {}",
            json
        );
        assert!(
            json.contains(r#""type":"text""#),
            "expected type:text in JSON: {}",
            json
        );
    }

    fn build_request(model: &str, instruction: &str) -> VisionRequest {
        vision_request(
            model,
            instruction,
            "data:image/png;base64,abc".to_string(),
            2048,
        )
    }
}
