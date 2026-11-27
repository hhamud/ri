//! Connection-scoped interactive operations. Unlike `runs.start`, submission
//! preserves steering, queued follow-ups, attachments, and the attached session.
//! Results acknowledge acceptance; application output arrives via `app.event`.

use crate::protocol::client::{AttachmentSpec, ClientMessage, PromptMode};
use crate::protocol::rpc::{Empty, Method, MethodSchema};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AttachAppSessionParams {
    /// `None` attaches or creates the default session, as in the desktop.
    pub session_id: Option<String>,
}

impl From<AttachAppSessionParams> for ClientMessage {
    fn from(params: AttachAppSessionParams) -> Self {
        Self::AttachSession {
            session_id: params.session_id,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SubmitAppPromptParams {
    pub content: String,
    /// Optional explicit session target; falls back to the connection's attached
    /// session when omitted so legacy clients stay wire-compatible.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attachments: Option<Vec<AttachmentSpec>>,
    #[serde(default)]
    pub mode: PromptMode,
}

impl From<SubmitAppPromptParams> for ClientMessage {
    fn from(params: SubmitAppPromptParams) -> Self {
        Self::Prompt {
            content: params.content,
            session_id: params.session_id,
            attachments: params.attachments,
            mode: params.mode,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InterruptAppPromptParams {
    /// Optional explicit session target; falls back to the connection's attached
    /// session when omitted (`{}`) so legacy clients stay wire-compatible.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
}

impl From<InterruptAppPromptParams> for ClientMessage {
    fn from(params: InterruptAppPromptParams) -> Self {
        match params.session_id {
            Some(session_id) => Self::InterruptSession { session_id },
            None => Self::Interrupt,
        }
    }
}

macro_rules! method {
    ($name:ident, $wire:literal, $params:ty) => {
        pub struct $name;
        impl Method for $name {
            const NAME: &'static str = $wire;
            type Params = $params;
            type Output = Empty;
        }
    };
}

method!(
    AttachAppSession,
    "app.sessions.attach",
    AttachAppSessionParams
);
method!(SubmitAppPrompt, "app.prompts.submit", SubmitAppPromptParams);
method!(
    InterruptAppPrompt,
    "app.prompts.interrupt",
    InterruptAppPromptParams
);

pub fn app_method_schemas() -> Vec<MethodSchema> {
    fn schema<M: Method>() -> MethodSchema {
        MethodSchema {
            name: M::NAME.to_string(),
            params: schemars::schema_for!(M::Params),
            result: schemars::schema_for!(M::Output),
        }
    }
    vec![
        schema::<AttachAppSession>(),
        schema::<SubmitAppPrompt>(),
        schema::<InterruptAppPrompt>(),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #[test]
        fn submission_preserves_content_session_attachments_and_steering(
            content in any::<String>(),
            session_id in proptest::option::of(any::<String>()),
            attachments in proptest::option::of(proptest::collection::vec((any::<String>(), any::<String>()), 0..8)),
            follow_up in any::<bool>(),
        ) {
            let mode = if follow_up { PromptMode::FollowUp } else { PromptMode::Steer };
            let attachments = attachments.map(|files| files.into_iter().map(|(name, path)| AttachmentSpec { name, path }).collect());
            let params = SubmitAppPromptParams {
                content: content.clone(),
                session_id: session_id.clone(),
                attachments: attachments.clone(),
                mode: mode.clone(),
            };
            let wire = serde_json::to_value(&params).unwrap();
            prop_assert_eq!(&wire["content"], &serde_json::to_value(&content).unwrap());
            prop_assert!(wire.get("type").is_none());
            prop_assert!(wire.get("payload").is_none());
            let decoded: SubmitAppPromptParams = serde_json::from_value(wire).unwrap();
            let ClientMessage::Prompt {
                content: actual,
                session_id: actual_session,
                attachments: files,
                mode: steering,
            } = decoded.into() else {
                return Err(TestCaseError::fail("expected a prompt operation"));
            };
            prop_assert_eq!(actual, content);
            prop_assert_eq!(actual_session, session_id);
            prop_assert_eq!(files, attachments);
            prop_assert_eq!(steering, mode);
        }

        #[test]
        fn omitted_prompt_options_keep_desktop_defaults(content in any::<String>()) {
            let raw = format!(r#"{{"content":{}}}"#, serde_json::to_string(&content).unwrap());
            let decoded: SubmitAppPromptParams = serde_json::from_str(&raw).unwrap();
            prop_assert_eq!(decoded.content, content);
            prop_assert_eq!(decoded.session_id, None);
            prop_assert_eq!(decoded.attachments, None);
            prop_assert_eq!(decoded.mode, PromptMode::Steer);
        }

        #[test]
        fn interrupting_preserves_optional_session_identity(session_id in proptest::option::of(any::<String>())) {
            let params = InterruptAppPromptParams { session_id: session_id.clone() };
            let raw = serde_json::to_string(&params).unwrap();
            if session_id.is_none() {
                prop_assert_eq!(&raw, "{}");
            }
            let decoded: InterruptAppPromptParams = serde_json::from_str(&raw).unwrap();
            match (session_id, ClientMessage::from(decoded)) {
                (Some(expected), ClientMessage::InterruptSession { session_id: actual }) => {
                    prop_assert_eq!(actual, expected);
                }
                (None, ClientMessage::Interrupt) => {}
                (_, other) => return Err(TestCaseError::fail(format!("unexpected interrupt operation: {other:?}"))),
            }
        }

        #[test]
        fn attaching_preserves_optional_session_identity(session_id in proptest::option::of(any::<String>())) {
            let params = AttachAppSessionParams { session_id: session_id.clone() };
            let raw = serde_json::to_string(&params).unwrap();
            let decoded: AttachAppSessionParams = serde_json::from_str(&raw).unwrap();
            let ClientMessage::AttachSession { session_id: actual } = decoded.into() else {
                return Err(TestCaseError::fail("expected an attach operation"));
            };
            prop_assert_eq!(actual, session_id);
        }

        #[test]
        fn interactive_methods_reject_unknown_parameters(field in "extra_[a-z]{1,20}") {
            let prompt = format!(r#"{{"content":"hello","{field}":1}}"#);
            prop_assert!(serde_json::from_str::<SubmitAppPromptParams>(&prompt).is_err());
            let attach = format!(r#"{{"session_id":null,"{field}":1}}"#);
            prop_assert!(serde_json::from_str::<AttachAppSessionParams>(&attach).is_err());
            let interrupt = format!(r#"{{"{field}":1}}"#);
            prop_assert!(serde_json::from_str::<InterruptAppPromptParams>(&interrupt).is_err());
        }
    }

    #[test]
    fn schemas_describe_named_parameters_and_defaults() {
        let schemas = app_method_schemas();
        assert_eq!(
            schemas
                .iter()
                .map(|schema| schema.name.as_str())
                .collect::<Vec<_>>(),
            [
                AttachAppSession::NAME,
                SubmitAppPrompt::NAME,
                InterruptAppPrompt::NAME
            ]
        );
        let prompt = schemas[1].params.schema.object.as_ref().unwrap();
        assert_eq!(
            prompt
                .required
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>(),
            ["content"]
        );
        assert!(prompt.properties.contains_key("session_id"));
        assert!(prompt.properties.contains_key("attachments"));
        assert!(prompt.properties.contains_key("mode"));
        assert_eq!(
            prompt.additional_properties.as_deref(),
            Some(&schemars::schema::Schema::Bool(false))
        );
        assert!(!prompt.properties.contains_key("type"));

        let interrupt = schemas[2].params.schema.object.as_ref().unwrap();
        assert!(interrupt.required.is_empty());
        assert!(interrupt.properties.contains_key("session_id"));
        assert_eq!(
            interrupt.additional_properties.as_deref(),
            Some(&schemars::schema::Schema::Bool(false))
        );
    }
}
