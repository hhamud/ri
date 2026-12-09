use serde::Deserialize;

const MAX_PROVIDER_ERROR_CHARS: usize = 500;

#[derive(Deserialize)]
struct ProviderErrorEnvelope {
    error: ProviderError,
}

#[derive(Deserialize)]
struct ProviderError {
    message: String,
}

pub fn provider_error_detail(body: &str) -> Option<String> {
    let detail = serde_json::from_str::<ProviderErrorEnvelope>(body)
        .map(|envelope| envelope.error.message)
        .unwrap_or_else(|_| body.to_string());
    let detail = detail.trim();
    if detail.is_empty() {
        return None;
    }

    Some(detail.chars().take(MAX_PROVIDER_ERROR_CHARS).collect())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ContextLengthRejection {
    pub window: Option<usize>,
    pub requested: Option<usize>,
}

impl ContextLengthRejection {
    pub fn is_unquantified(&self) -> bool {
        self.window.is_none() && self.requested.is_none()
    }
}

const CONTEXT_LENGTH_PHRASES: &[&str] = &[
    "maximum context length",
    "context_length_exceeded",
    "context length exceeded",
    "context window exceeded",
    "exceeds the maximum number of tokens",
    "exceeds the available context size",
    "prompt is too long",
    "input length exceeds",
    "exceeds the configured limit",
    "exceed the configured limit",
    "reduce the length of the messages",
    "maximum prompt length",
    "too many tokens",
];

const WINDOW_MARKERS: &[&str] = &[
    "maximum context length is",
    "maximum context length of",
    "maximum number of tokens allowed",
    "maximum prompt length is",
    "configured limit of",
    "configured maximum of",
    "context window is",
    "context length is",
    "context length of",
    "context size is",
    "tokens >",
];

const REQUESTED_MARKERS: &[&str] = &[
    "you requested",
    "your messages resulted in",
    "input token count",
    "prompt is too long",
    "request was",
];

pub fn context_length_rejection(body: &str) -> Option<ContextLengthRejection> {
    let haystack = body.to_ascii_lowercase();
    if !CONTEXT_LENGTH_PHRASES
        .iter()
        .any(|phrase| haystack.contains(phrase))
    {
        return None;
    }
    Some(ContextLengthRejection {
        window: first_number_after(&haystack, WINDOW_MARKERS),
        requested: first_number_after(&haystack, REQUESTED_MARKERS),
    })
}

fn first_number_after(haystack: &str, markers: &[&str]) -> Option<usize> {
    let mut best: Option<(usize, usize)> = None;
    for marker in markers {
        let Some(at) = haystack.find(marker) else {
            continue;
        };
        let after = at + marker.len();
        let Some(number) = number_from(&haystack[after..]) else {
            continue;
        };
        if best.is_none_or(|(position, _)| at < position) {
            best = Some((at, number));
        }
    }
    best.map(|(_, number)| number)
}

fn number_from(text: &str) -> Option<usize> {
    let start = text.find(|c: char| c.is_ascii_digit())?;
    let digits: String = text[start..]
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == ',' || *c == '_')
        .filter(char::is_ascii_digit)
        .collect();
    digits.parse::<usize>().ok().filter(|count| *count > 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_structured_messages_and_ignores_empty_bodies() {
        assert_eq!(
            provider_error_detail(r#"{"error":{"message":"Invalid API key"}}"#).as_deref(),
            Some("Invalid API key")
        );
        assert_eq!(provider_error_detail("  \n\t "), None);
    }

    #[test]
    fn bounds_structured_and_plain_text_details_on_char_boundaries() {
        let long_unicode = "🦀".repeat(MAX_PROVIDER_ERROR_CHARS + 20);
        let structured = format!(r#"{{"error":{{"message":"{long_unicode}"}}}}"#);

        for body in [&structured, &long_unicode] {
            let detail = provider_error_detail(body).expect("detail");
            assert_eq!(detail.chars().count(), MAX_PROVIDER_ERROR_CHARS);
            assert!(detail.chars().all(|character| character == '🦀'));
        }
    }

    #[test]
    fn a_vllm_refusal_names_the_window_and_what_was_requested() {
        let rejection = context_length_rejection(
            r#"{"object":"error","message":"This model's maximum context length is 1048576 tokens. However, you requested 3713882 tokens (3713882 in the messages, 0 in the completion). Please reduce the length of the messages or completion.","type":"BadRequestError","code":400}"#,
        )
        .expect("a context rejection");
        assert_eq!(rejection.window, Some(1_048_576));
        assert_eq!(rejection.requested, Some(3_713_882));
    }

    #[test]
    fn the_other_provider_wordings_are_recognised_too() {
        let anthropic = context_length_rejection(
            r#"{"error":{"message":"prompt is too long: 213462 tokens > 200000 maximum"}}"#,
        )
        .expect("a context rejection");
        assert_eq!(anthropic.window, Some(200_000));
        assert_eq!(anthropic.requested, Some(213_462));

        let gemini = context_length_rejection(
            "The input token count (1300000) exceeds the maximum number of tokens allowed (1048576).",
        )
        .expect("a context rejection");
        assert_eq!(gemini.window, Some(1_048_576));
        assert_eq!(gemini.requested, Some(1_300_000));

        let openai = context_length_rejection(
            r#"{"error":{"message":"This model's maximum context length is 128,000 tokens.","type":"invalid_request_error","code":"context_length_exceeded"}}"#,
        )
        .expect("a context rejection");
        assert_eq!(openai.window, Some(128_000));
        assert_eq!(openai.requested, None);

        let llama_cpp = context_length_rejection(
            "the request exceeds the available context size, try increasing it",
        )
        .expect("a context rejection");
        assert!(llama_cpp.is_unquantified());
        assert!(context_length_rejection(
            "Please reduce the length of the messages or completion."
        )
        .expect("a context rejection")
        .is_unquantified());
    }

    #[test]
    fn every_other_failure_stays_a_plain_error() {
        for body in [
            r#"{"error":{"message":"Invalid API key"}}"#,
            r#"{"error":{"message":"Rate limit reached for gpt-4o in organization org-x"}}"#,
            r#"{"error":{"message":"The model `ghost` does not exist"}}"#,
            r#"{"error":{"message":"unsupported_parameter: 'tools' is not supported"}}"#,
            "",
        ] {
            assert_eq!(
                context_length_rejection(body),
                None,
                "{body} is not a context-length refusal"
            );
        }
    }

    #[test]
    fn a_quota_note_mentioning_tokens_is_not_a_context_refusal() {
        assert_eq!(
            context_length_rejection(
                r#"{"error":{"message":"You exceeded your current quota of 10000 tokens for this plan"}}"#,
            ),
            None
        );
    }
}
