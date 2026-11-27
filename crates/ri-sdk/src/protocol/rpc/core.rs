//! Versioned JSON-RPC contracts shared by desktop and automation clients.
//!
//! The raw JSON is confined to envelopes; every method has concrete parameters
//! and a concrete result. Request IDs correlate messages, not durable executions.

use schemars::JsonSchema;
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::value::RawValue;

pub const PROTOCOL_VERSION: u32 = 1;
pub const MAX_IN_FLIGHT: usize = 32;

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub enum JsonRpcVersion {
    #[serde(rename = "2.0")]
    V2,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum RequestId {
    Text(String),
    Number(i64),
    Null,
}

fn request_id<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<RequestId>, D::Error> {
    RequestId::deserialize(deserializer).map(Some)
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub jsonrpc: JsonRpcVersion,
    #[serde(
        default,
        deserialize_with = "request_id",
        skip_serializing_if = "Option::is_none"
    )]
    pub id: Option<RequestId>,
    pub method: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub params: Option<Box<RawValue>>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Response<T> {
    Success(Success<T>),
    Failure(Failure),
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Success<T> {
    pub jsonrpc: JsonRpcVersion,
    pub id: RequestId,
    pub result: T,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Failure {
    pub jsonrpc: JsonRpcVersion,
    pub id: Option<RequestId>,
    pub error: RpcError,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
pub struct RpcError {
    pub code: i32,
    pub message: String,
}

impl std::fmt::Display for RpcError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} ({})", self.message, self.code)
    }
}

impl std::error::Error for RpcError {}

impl RpcError {
    pub fn new(code: i32, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    pub fn invalid_params(message: impl Into<String>) -> Self {
        Self::new(-32602, message)
    }

    pub fn internal() -> Self {
        Self::new(-32603, "Internal server error")
    }
}

/// The desktop's application operations, carried over RPC so the app can use
/// one transport. `app.command` accepts one unpromoted application operation; every
/// reply arrives as an `app.event` notification on the same connection. New
/// integrations should prefer the domain methods (`runs.*`, `sessions.create`,
/// `model.complete`); this bridge exists so the existing desktop can move
/// without a forty-method surface, and its operations can be promoted one at a
/// time. Attach, interactive prompt submission and interrupt already have
/// dedicated methods in `ri-sdk-protocol-client::rpc`.
pub const APP_COMMAND: &str = "app.command";
pub const APP_EVENT: &str = "app.event";

pub const NOT_INITIALIZED: i32 = -32001;
pub const NOT_FOUND: i32 = -32004;
pub const BUSY: i32 = -32005;
pub const CONFLICT: i32 = -32009;
pub const PROVIDER_FAILED: i32 = -32010;
pub const DEADLINE_EXCEEDED: i32 = -32011;
pub const CANCELLED: i32 = -32012;

/// A schema-described method, suitable for a typed client or generated bindings.
pub trait Method {
    const NAME: &'static str;
    type Params: Serialize + DeserializeOwned + JsonSchema;
    type Output: Serialize + DeserializeOwned + JsonSchema;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InitializeParams {
    pub protocol_version: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct InitializeResult {
    pub protocol_version: u32,
    pub methods: Vec<String>,
    pub event_recovery: EventRecovery,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum EventRecovery {
    /// Token notifications are transient; recover final state using runs.get.
    RunSnapshot,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ModelSelection {
    /// Exact configured provider identity; a URL/key cannot be supplied here.
    pub provider: Option<String>,
    pub model: Option<String>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Thinking {
    None,
    Low,
    Medium,
    High,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CompleteParams {
    pub system: String,
    pub user: String,
    #[serde(default)]
    pub selection: ModelSelection,
    pub max_output_tokens: Option<u32>,
    pub thinking: Option<Thinking>,
    /// Server execution deadline, 1..=600 seconds; defaults to 120.
    pub timeout_secs: Option<u64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
pub struct Usage {
    pub prompt_tokens: u32,
    pub completion_tokens: u32,
    pub total_tokens: u32,
    pub cache_hit_tokens: u32,
    pub cache_miss_tokens: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum FinishReason {
    Stop,
    Length,
    ContentFilter,
    Other(String),
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct CompleteResult {
    pub text: String,
    /// None means the provider did not report token usage, not zero consumption.
    pub usage: Option<Usage>,
    pub provider: String,
    pub model: String,
    pub finish_reason: FinishReason,
}

macro_rules! identifier {
    ($name:ident) => {
        #[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
        #[serde(transparent)]
        pub struct $name(pub String);
    };
}
identifier!(SessionId);
identifier!(RunId);

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CreateSessionParams {
    pub workspace_id: String,
    #[serde(default)]
    pub selection: ModelSelection,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct CreateSessionResult {
    pub session_id: SessionId,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct StartRunParams {
    pub session_id: SessionId,
    pub prompt: String,
    /// Scoped to this session. Reusing a key with different input is an error.
    pub request_key: Option<String>,
    /// Includes time waiting for the session; defaults to 600, maximum 3600.
    pub timeout_secs: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct StartRunResult {
    pub run_id: RunId,
    pub session_id: SessionId,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RunParams {
    pub run_id: RunId,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct RunSnapshot {
    pub run_id: RunId,
    pub session_id: SessionId,
    pub state: RunState,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum RunState {
    Queued,
    Running,
    Cancelling,
    Succeeded { output: String, usage: Usage },
    Failed { error: RpcError },
    Cancelled,
    Interrupted,
}

impl RunState {
    pub fn is_terminal(&self) -> bool {
        matches!(
            self,
            Self::Succeeded { .. } | Self::Failed { .. } | Self::Cancelled | Self::Interrupted
        )
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SubscribeParams {
    pub run_id: RunId,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SubscriptionResult {
    pub run: RunSnapshot,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Empty {}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CancelRequestParams {
    pub request_id: RequestId,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct RunEvent {
    pub run_id: RunId,
    pub session_id: SessionId,
    pub sequence: u64,
    pub event: RunEventKind,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RunEventKind {
    State {
        state: RunState,
    },
    Text {
        text: String,
    },
    ToolStarted {
        call_id: String,
        name: String,
    },
    ToolProgress {
        call_id: String,
        text: String,
    },
    ToolFinished {
        call_id: String,
    },
    #[serde(other)]
    Unknown,
}

macro_rules! method {
    ($name:ident, $wire:literal, $params:ty, $output:ty) => {
        pub struct $name;
        impl Method for $name {
            const NAME: &'static str = $wire;
            type Params = $params;
            type Output = $output;
        }
    };
}
method!(
    Initialize,
    "system.initialize",
    InitializeParams,
    InitializeResult
);
method!(Complete, "model.complete", CompleteParams, CompleteResult);
method!(
    CreateSession,
    "sessions.create",
    CreateSessionParams,
    CreateSessionResult
);
method!(StartRun, "runs.start", StartRunParams, StartRunResult);
method!(GetRun, "runs.get", RunParams, RunSnapshot);
method!(CancelRun, "runs.cancel", RunParams, RunSnapshot);
method!(
    Subscribe,
    "events.subscribe",
    SubscribeParams,
    SubscriptionResult
);
method!(Unsubscribe, "events.unsubscribe", SubscribeParams, Empty);
method!(CancelRequest, "requests.cancel", CancelRequestParams, Empty);

#[derive(Debug, Serialize, Deserialize)]
pub struct Notification<T> {
    pub jsonrpc: JsonRpcVersion,
    pub method: String,
    pub params: T,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MethodSchema {
    pub name: String,
    pub params: schemars::schema::RootSchema,
    pub result: schemars::schema::RootSchema,
}

fn schema<M: Method>() -> MethodSchema {
    MethodSchema {
        name: M::NAME.to_string(),
        params: schemars::schema_for!(M::Params),
        result: schemars::schema_for!(M::Output),
    }
}

pub fn method_schemas() -> Vec<MethodSchema> {
    let mut schemas = vec![
        schema::<Initialize>(),
        schema::<Complete>(),
        schema::<CreateSession>(),
        schema::<StartRun>(),
        schema::<GetRun>(),
        schema::<CancelRun>(),
        schema::<Subscribe>(),
        schema::<Unsubscribe>(),
        schema::<CancelRequest>(),
    ];
    schemas.push(MethodSchema {
        name: APP_COMMAND.to_string(),
        params: app_command_schema(),
        result: schemars::schema_for!(Empty),
    });
    schemas
}

/// `app.command` params are the desktop's typed application message: a `type`
/// tag naming the operation plus that operation's fields. The individual shapes
/// are documented by the application protocol types, so the schema states the
/// envelope rather than duplicating forty variants here.
fn app_command_schema() -> schemars::schema::RootSchema {
    use schemars::schema::{InstanceType, Metadata, RootSchema, SchemaObject};
    RootSchema {
        meta_schema: None,
        schema: SchemaObject {
            metadata: Some(Box::new(Metadata {
                title: Some("app.command params".to_string()),
                description: Some(
                    "One application message: a `type` tag naming the operation and its \
                     parameters as the payload object."
                        .to_string(),
                ),
                ..Default::default()
            })),
            instance_type: Some(InstanceType::Object.into()),
            ..Default::default()
        },
        definitions: Default::default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn id() -> impl Strategy<Value = RequestId> {
        prop_oneof![
            any::<String>().prop_map(RequestId::Text),
            any::<i64>().prop_map(RequestId::Number),
            Just(RequestId::Null)
        ]
    }

    #[derive(Serialize)]
    struct TestResponse {
        jsonrpc: JsonRpcVersion,
        id: RequestId,
        #[serde(skip_serializing_if = "Option::is_none")]
        result: Option<()>,
        #[serde(skip_serializing_if = "Option::is_none")]
        error: Option<RpcError>,
    }

    proptest! {
        #[test]
        fn responses_require_exactly_one_result_or_error(
            id in id(), code in any::<i32>(), message in any::<String>(),
            has_result in any::<bool>(), has_error in any::<bool>(),
        ) {
            let wire = serde_json::to_string(&TestResponse {
                jsonrpc: JsonRpcVersion::V2, id,
                result: has_result.then_some(()), error: has_error.then_some(RpcError::new(code, message)),
            }).unwrap();
            prop_assert_eq!(serde_json::from_str::<Response<()>>(&wire).is_ok(), has_result ^ has_error);
        }

        #[test]
        fn request_ids_and_named_params_survive_the_envelope(
            id in proptest::option::of(id()), method in any::<String>(), run_id in any::<String>(),
        ) {
            let request = Request {
                jsonrpc: JsonRpcVersion::V2, id: id.clone(), method: method.clone(),
                params: Some(serde_json::value::to_raw_value(&RunParams { run_id: RunId(run_id.clone()) }).unwrap()),
            };
            let raw = serde_json::to_string(&request).unwrap();
            let decoded: Request = serde_json::from_str(&raw).unwrap();
            prop_assert_eq!(decoded.id, id);
            prop_assert_eq!(decoded.method, method);
            let params: RunParams = serde_json::from_str(decoded.params.unwrap().get()).unwrap();
            prop_assert_eq!(params.run_id.0, run_id);
        }

        #[test]
        fn unsupported_envelope_versions_are_rejected(version in any::<String>().prop_filter("unsupported version", |v| v != "2.0")) {
            let version = serde_json::to_string(&version).unwrap();
            let raw = format!(r#"{{"jsonrpc":{version},"id":1,"method":"runs.get"}}"#);
            prop_assert!(serde_json::from_str::<Request>(&raw).is_err());
        }

        #[test]
        fn fractional_request_ids_are_rejected(integer in -1_000_000i32..1_000_000) {
            let id = f64::from(integer) + 0.5;
            let raw = format!(r#"{{"jsonrpc":"2.0","id":{id},"method":"runs.get"}}"#);
            prop_assert!(serde_json::from_str::<Request>(&raw).is_err());
        }

        #[test]
        fn unknown_request_fields_are_rejected(extra in "extra_[a-z]{1,20}") {
            let raw = format!(r#"{{"jsonrpc":"2.0","id":1,"method":"runs.get","{extra}":true}}"#);
            prop_assert!(serde_json::from_str::<Request>(&raw).is_err());
        }

        #[test]
        fn explicit_null_id_is_distinct_from_a_notification(method in any::<String>()) {
            let mut request = Request { jsonrpc: JsonRpcVersion::V2, method, id: None, params: None };
            let notification: Request = serde_json::from_str(&serde_json::to_string(&request).unwrap()).unwrap();
            prop_assert_eq!(notification.id, None);
            request.id = Some(RequestId::Null);
            let decoded: Request = serde_json::from_str(&serde_json::to_string(&request).unwrap()).unwrap();
            prop_assert_eq!(decoded.id, Some(RequestId::Null));
        }

        #[test]
        fn terminal_states_remain_terminal_after_serialization(output in any::<String>(), code in any::<i32>(), message in any::<String>()) {
            let states = [
                (RunState::Queued, false), (RunState::Running, false), (RunState::Cancelling, false),
                (RunState::Succeeded { output, usage: Usage::default() }, true),
                (RunState::Failed { error: RpcError::new(code, message) }, true),
                (RunState::Cancelled, true), (RunState::Interrupted, true),
            ];
            for (state, terminal) in states {
                let encoded = serde_json::to_string(&state).unwrap();
                let decoded: RunState = serde_json::from_str(&encoded).unwrap();
                prop_assert_eq!(decoded.is_terminal(), terminal);
                prop_assert_eq!(serde_json::to_string(&decoded).unwrap(), encoded);
            }
        }
    }
}
