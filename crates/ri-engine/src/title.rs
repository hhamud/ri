use ri_sdk::config::ModelConfig;
use tokio_util::sync::CancellationToken;

use crate::completion::{complete_with, CompletionError, CompletionRequest};

pub const INSTRUCTION: &str = include_str!("../../../prompts/session-title.md");
pub const MAX_TITLE_CHARS: usize = 80;

const MAX_OUTPUT_TOKENS: u32 = 64;
const MAX_PROMPT_CHARS: usize = 4_000;

pub fn request(initial_prompt: &str) -> CompletionRequest {
    CompletionRequest {
        system: INSTRUCTION.to_string(),
        user: initial_prompt.chars().take(MAX_PROMPT_CHARS).collect(),
        max_output_tokens: Some(MAX_OUTPUT_TOKENS),
        thinking: None,
    }
}

pub async fn generate(
    client: &reqwest::Client,
    model_config: &ModelConfig,
    initial_prompt: &str,
    cancel: &CancellationToken,
) -> Result<Option<String>, CompletionError> {
    let output = complete_with(client, model_config, request(initial_prompt), cancel).await?;
    Ok(clean(&output.text))
}

pub fn clean(raw: &str) -> Option<String> {
    let line = raw.lines().map(str::trim).find(|line| !line.is_empty())?;
    let line = strip_label(line);
    let line: String = line.chars().filter(|ch| !ch.is_control()).collect();
    let line = line
        .trim_matches(|ch: char| {
            matches!(
                ch,
                '"' | '\''
                    | '`'
                    | '*'
                    | '_'
                    | '#'
                    | '\u{201c}'
                    | '\u{201d}'
                    | '\u{2018}'
                    | '\u{2019}'
            )
        })
        .trim();
    let line = line.strip_suffix('.').unwrap_or(line);
    let collapsed = line.split_whitespace().collect::<Vec<_>>().join(" ");
    let bounded: String = collapsed.chars().take(MAX_TITLE_CHARS).collect();
    let bounded = bounded.trim_end();
    (!bounded.is_empty()).then(|| bounded.to_string())
}

fn strip_label(line: &str) -> &str {
    let Some((label, rest)) = line.split_once(':') else {
        return line;
    };
    let label = label.trim();
    if label.eq_ignore_ascii_case("title") || label.eq_ignore_ascii_case("session title") {
        rest.trim()
    } else {
        line
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_request_carries_only_the_initial_prompt_and_no_reasoning() {
        let request = request("Fix the parser crash when paths contain emoji");
        assert_eq!(request.system, INSTRUCTION);
        assert_eq!(
            request.user,
            "Fix the parser crash when paths contain emoji"
        );
        assert_eq!(request.max_output_tokens, Some(MAX_OUTPUT_TOKENS));
        assert!(request.thinking.is_none());
    }

    #[test]
    fn a_quoted_labelled_or_markdown_reply_cleans_to_the_title() {
        assert_eq!(
            clean(" \"Fix the parser crash.\"\n").as_deref(),
            Some("Fix the parser crash")
        );
        assert_eq!(
            clean("Title: **Restore session titles**\n\nBecause the list showed seven words.")
                .as_deref(),
            Some("Restore session titles")
        );
        assert_eq!(
            clean("Session title: `Generate titles from the model`").as_deref(),
            Some("Generate titles from the model")
        );
        assert_eq!(
            clean("# Fix:   parser crash").as_deref(),
            Some("Fix: parser crash")
        );
    }

    #[test]
    fn a_reply_without_a_title_yields_none() {
        assert!(clean("").is_none());
        assert!(clean(" \n\t\n").is_none());
        assert!(clean("\"\"\n").is_none());
        assert!(clean("\"*\"").is_none());
    }

    #[test]
    fn titles_and_prompts_are_bounded_on_a_char_boundary() {
        let title = clean(&"é".repeat(200)).expect("a long title still cleans");
        assert_eq!(title.chars().count(), MAX_TITLE_CHARS);
        let request = request(&"x".repeat(10_000));
        assert_eq!(request.user.chars().count(), MAX_PROMPT_CHARS);
    }

    #[test]
    fn control_characters_never_reach_the_title() {
        assert_eq!(
            clean("Fix\u{0} the\u{7} crash").as_deref(),
            Some("Fix the crash")
        );
    }
}
