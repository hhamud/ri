//! Tests for ThinkingLevel feature

use ri_sdk::config::{model_supports_reasoning_effort, ModelConfig, ThinkingLevel};

#[test]
fn test_thinking_level_variants() {
    assert_eq!(ThinkingLevel::None as u8, 0);
    assert_eq!(ThinkingLevel::Minimal as u8, 1);
    assert_eq!(ThinkingLevel::Low as u8, 2);
    assert_eq!(ThinkingLevel::Medium as u8, 3);
    assert_eq!(ThinkingLevel::High as u8, 4);
    assert_eq!(ThinkingLevel::Max as u8, 5);
}

#[test]
fn test_thinking_level_default() {
    let default: ThinkingLevel = Default::default();
    assert_eq!(default, ThinkingLevel::High);
}

#[test]
fn test_thinking_level_as_str() {
    assert_eq!(ThinkingLevel::None.as_str(), "none");
    assert_eq!(ThinkingLevel::Minimal.as_str(), "minimal");
    assert_eq!(ThinkingLevel::Low.as_str(), "low");
    assert_eq!(ThinkingLevel::Medium.as_str(), "medium");
    assert_eq!(ThinkingLevel::High.as_str(), "high");
    assert_eq!(ThinkingLevel::Max.as_str(), "max");
}

#[test]
fn test_thinking_level_display_name() {
    assert_eq!(ThinkingLevel::None.display_name(), "None");
    assert_eq!(ThinkingLevel::Minimal.display_name(), "Minimal");
    assert_eq!(ThinkingLevel::Low.display_name(), "Low");
    assert_eq!(ThinkingLevel::Medium.display_name(), "Medium");
    assert_eq!(ThinkingLevel::High.display_name(), "High");
    assert_eq!(ThinkingLevel::Max.display_name(), "Max");
}

#[test]
fn test_thinking_level_icon() {
    assert_eq!(ThinkingLevel::None.icon(), "–");
    assert_eq!(ThinkingLevel::Minimal.icon(), "·");
    assert_eq!(ThinkingLevel::Low.icon(), "🚀");
    assert_eq!(ThinkingLevel::Medium.icon(), "⚡");
    assert_eq!(ThinkingLevel::High.icon(), "🧠");
    assert_eq!(ThinkingLevel::Max.icon(), "🔥");
}

#[test]
fn test_thinking_level_parse() {
    assert_eq!(ThinkingLevel::parse("none"), Some(ThinkingLevel::None));
    assert_eq!(
        ThinkingLevel::parse("minimal"),
        Some(ThinkingLevel::Minimal)
    );
    assert_eq!(ThinkingLevel::parse("low"), Some(ThinkingLevel::Low));
    assert_eq!(ThinkingLevel::parse("medium"), Some(ThinkingLevel::Medium));
    assert_eq!(ThinkingLevel::parse("high"), Some(ThinkingLevel::High));
    assert_eq!(ThinkingLevel::parse("max"), Some(ThinkingLevel::Max));
    assert_eq!(ThinkingLevel::parse("LOW"), Some(ThinkingLevel::Low));
    assert_eq!(ThinkingLevel::parse("no"), Some(ThinkingLevel::None));
    assert_eq!(ThinkingLevel::parse("off"), Some(ThinkingLevel::None));
    assert_eq!(ThinkingLevel::parse("invalid"), None);
}

#[test]
fn test_reasoning_effort_clamps() {
    assert_eq!(ThinkingLevel::None.reasoning_effort(), None);
    assert_eq!(ThinkingLevel::Minimal.reasoning_effort(), Some("low"));
    assert_eq!(ThinkingLevel::Low.reasoning_effort(), Some("low"));
    assert_eq!(ThinkingLevel::Medium.reasoning_effort(), Some("medium"));
    assert_eq!(ThinkingLevel::High.reasoning_effort(), Some("high"));
    assert_eq!(ThinkingLevel::Max.reasoning_effort(), Some("high"));
}

#[test]
fn test_model_config_default_thinking_level() {
    let config = ModelConfig::default();
    assert_eq!(config.thinking_level, ThinkingLevel::High);
}

#[test]
fn test_model_config_with_thinking_level() {
    let config = ModelConfig {
        thinking_level: ThinkingLevel::Medium,
        ..Default::default()
    };
    assert_eq!(config.thinking_level, ThinkingLevel::Medium);
}

#[test]
fn test_model_supports_reasoning_effort_gate() {
    assert!(!model_supports_reasoning_effort(
        "grok-4.20-0309-non-reasoning"
    ));
    assert!(!model_supports_reasoning_effort("grok-4.20-0309-reasoning"));
    assert!(!model_supports_reasoning_effort("grok-4.20"));
    assert!(model_supports_reasoning_effort("grok-4.3"));
    assert!(!model_supports_reasoning_effort("grok-3"));
    assert!(!model_supports_reasoning_effort("grok-3-mini"));
    assert!(!model_supports_reasoning_effort("grok-code-fast-1"));
    assert!(model_supports_reasoning_effort("grok-composer-2.5-fast"));
    assert!(model_supports_reasoning_effort("deepseek-v4-flash"));
    assert!(model_supports_reasoning_effort(""));
}

#[test]
fn test_reasoning_effort_for_model() {
    assert_eq!(
        ThinkingLevel::High.reasoning_effort_for_model("grok-4.20-0309-non-reasoning"),
        None
    );
    assert_eq!(
        ThinkingLevel::High.reasoning_effort_for_model("grok-3"),
        None
    );
    assert_eq!(
        ThinkingLevel::High.reasoning_effort_for_model("grok-code-fast-1"),
        None
    );
    assert_eq!(
        ThinkingLevel::High.reasoning_effort_for_model("grok-4.20-0309-reasoning"),
        None
    );
    assert_eq!(
        ThinkingLevel::None.reasoning_effort_for_model("grok-4.20-0309-reasoning"),
        None
    );
}
