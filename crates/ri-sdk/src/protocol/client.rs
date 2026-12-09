use crate::config::{NetPosture, ProviderCategory, ThinkingLevel};
use crate::protocol::shared::*;
use crate::protocol::workspace::{
    TodoActionPayload, WorkspaceActionPayload, WorkspaceFileActionPayload,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Default, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PromptMode {
    #[default]
    Steer,
    FollowUp,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
pub struct AttachmentSpec {
    pub name: String,
    pub path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PanelImage {
    pub name: String,
    pub mime: String,
    pub data_b64: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OAuthCredentialPayload {
    pub access_token: String,
    pub refresh_token: String,
    pub expires_at: i64,
    pub token_endpoint: String,
    pub client_id: String,
    pub redirect_uri: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum ProviderCredentialUpdate {
    #[default]
    Keep,
    SetApiKey {
        api_key: String,
    },
    SetOAuth {
        oauth: OAuthCredentialPayload,
    },
    Clear,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", content = "payload")]
pub enum ClientMessage {
    #[serde(rename = "authenticate")]
    Authenticate { token: String },

    #[serde(rename = "attach_session")]
    AttachSession { session_id: Option<String> },

    #[serde(rename = "prompt")]
    Prompt {
        content: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        attachments: Option<Vec<AttachmentSpec>>,
        #[serde(default)]
        mode: PromptMode,
    },

    #[serde(rename = "interrupt")]
    Interrupt,

    #[serde(rename = "interrupt_session")]
    InterruptSession { session_id: String },

    #[serde(rename = "ping")]
    Ping,

    #[serde(rename = "set_thinking_level")]
    SetThinkingLevel { level: ThinkingLevel },

    #[serde(rename = "set_net_posture")]
    SetNetPosture { posture: NetPosture },

    #[serde(rename = "get_net_posture")]
    GetNetPosture,

    #[serde(rename = "set_cage_settings")]
    SetCageSettings {
        #[serde(flatten)]
        settings: CagePolicySettings,
    },

    #[serde(rename = "get_cage_settings")]
    GetCageSettings,

    #[serde(rename = "set_session_access")]
    SetSessionAccess {
        session_id: String,
        policy: SessionAccessPolicy,
    },

    #[serde(rename = "get_session_access")]
    GetSessionAccess { session_id: String },

    #[serde(rename = "set_max_tokens")]
    SetMaxTokens { max_tokens: u32 },

    #[serde(rename = "set_temperature")]
    SetTemperature { temperature: f64 },

    #[serde(rename = "update_provider")]
    UpdateProvider {
        name: String,
        new_name: Option<String>,
        api_url: Option<String>,
        #[serde(default)]
        credential: ProviderCredentialUpdate,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        category: Option<ProviderCategory>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        config: Option<String>,
    },

    #[serde(rename = "update_config")]
    UpdateConfig {
        model: Option<String>,
        thinking_level: Option<ThinkingLevel>,
    },

    #[serde(rename = "get_server_config")]
    GetServerConfig,

    #[serde(rename = "set_serper_key")]
    SetSerperKey {
        #[serde(default)]
        api_key: Option<String>,
    },

    #[serde(rename = "new_session")]
    NewSession,

    #[serde(rename = "new_session_in_workspace")]
    NewSessionInWorkspace { workspace_id: String },

    #[serde(rename = "new_host_session")]
    NewHostSession {
        #[serde(default)]
        policy: Option<SessionAccessPolicy>,
    },

    #[serde(rename = "get_tree")]
    GetTree,

    #[serde(rename = "get_sessions")]
    GetSessions,

    #[serde(rename = "get_models")]
    GetModels,

    #[serde(rename = "set_model")]
    SetModel {
        model_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        provider: Option<String>,
    },

    #[serde(rename = "fork")]
    Fork { entry_id: String },

    #[serde(rename = "edit_message")]
    EditMessage {
        entry_id: Option<String>,
        entry_index: usize,
        new_content: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        annotations: Option<Vec<EditAnnotation>>,
    },

    #[serde(rename = "return_to_parent")]
    ReturnToParent,

    #[serde(rename = "get_tools")]
    GetTools,

    #[serde(rename = "get_providers")]
    GetProviders,

    #[serde(rename = "add_provider")]
    AddProvider {
        name: String,
        api_url: String,
        api_key: Option<String>,
        #[serde(default)]
        category: ProviderCategory,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        config: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        oauth: Option<OAuthCredentialPayload>,
    },

    #[serde(rename = "remove_provider")]
    RemoveProvider { name: String },

    #[serde(rename = "refresh_models")]
    RefreshModels {
        #[serde(skip_serializing_if = "Option::is_none")]
        provider_name: Option<String>,
    },

    #[serde(rename = "delete_session")]
    DeleteSession {
        session_id: String,
        #[serde(default)]
        confirmed: bool,
    },

    #[serde(rename = "delete_all_sessions")]
    DeleteAllSessions {
        #[serde(default)]
        confirmation: Option<String>,
    },

    #[serde(rename = "run_tool")]
    RunTool { name: String, arguments: String },

    #[serde(rename = "get_entry_content")]
    GetEntryContent { entry_index: usize },

    #[serde(rename = "toggle_pin")]
    TogglePin { session_id: String },

    #[serde(rename = "remove_message")]
    RemoveMessage { entry_id: String },

    #[serde(rename = "save_panel_state")]
    SavePanelState {
        panel_state: crate::session::PanelState,
    },

    #[serde(rename = "panel_action_ack")]
    PanelActionAck {
        request_id: String,
        ok: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },

    #[serde(rename = "panel_snapshot")]
    PanelSnapshot {
        request_id: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        text: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        outer_html: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        image: Option<PanelImage>,
    },

    #[serde(rename = "get_usage")]
    GetUsage,

    #[serde(rename = "workspace_action")]
    WorkspaceAction { action: WorkspaceActionPayload },

    #[serde(rename = "workspace_file_action")]
    WorkspaceFileAction { action: WorkspaceFileActionPayload },

    #[serde(rename = "todo_action")]
    TodoAction { action: TodoActionPayload },

    #[serde(rename = "unified_search")]
    UnifiedSearch {
        query: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        scope: Option<Vec<String>>,
    },

    #[serde(rename = "resolve_mentions")]
    ResolveMentions { text: String },

    #[serde(rename = "get_balance")]
    GetBalance,

    #[serde(rename = "get_limits")]
    GetLimits,

    #[serde(rename = "set_provider_ceiling")]
    SetProviderCeiling {
        provider: String,
        window: crate::protocol::shared::LimitWindow,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tokens: Option<u64>,
    },

    #[serde(rename = "get_undo_history")]
    GetUndoHistory { session_id: String },

    #[serde(rename = "undo_turn")]
    UndoTurn {
        session_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        turn_id: Option<String>,
        #[serde(default)]
        force: bool,
    },

    #[serde(rename = "undo_step")]
    UndoStep {
        session_id: String,
        step_id: i64,
        #[serde(default)]
        force: bool,
    },

    #[serde(rename = "undo_file")]
    UndoFile {
        session_id: String,
        turn_id: String,
        rel_path: String,
        #[serde(default)]
        force: bool,
    },

    #[serde(rename = "redo_turn")]
    RedoTurn {
        session_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        turn_id: Option<String>,
        #[serde(default)]
        force: bool,
    },
}

impl ClientMessage {
    pub fn authenticate(token: impl Into<String>) -> Self {
        Self::Authenticate {
            token: token.into(),
        }
    }

    pub fn prompt(content: impl Into<String>) -> Self {
        Self::Prompt {
            content: content.into(),
            session_id: None,
            attachments: None,
            mode: PromptMode::Steer,
        }
    }

    pub fn prompt_with_mode(content: impl Into<String>, mode: PromptMode) -> Self {
        Self::Prompt {
            content: content.into(),
            session_id: None,
            attachments: None,
            mode,
        }
    }

    pub fn prompt_in_session(
        session_id: impl Into<String>,
        content: impl Into<String>,
        mode: PromptMode,
    ) -> Self {
        Self::Prompt {
            content: content.into(),
            session_id: Some(session_id.into()),
            attachments: None,
            mode,
        }
    }

    pub fn interrupt() -> Self {
        Self::Interrupt
    }

    pub fn interrupt_session(session_id: impl Into<String>) -> Self {
        Self::InterruptSession {
            session_id: session_id.into(),
        }
    }

    pub fn attach_session(session_id: Option<String>) -> Self {
        Self::AttachSession { session_id }
    }

    pub fn ping() -> Self {
        Self::Ping
    }

    pub fn set_thinking_level(level: ThinkingLevel) -> Self {
        Self::SetThinkingLevel { level }
    }

    pub fn set_max_tokens(max_tokens: u32) -> Self {
        Self::SetMaxTokens { max_tokens }
    }

    pub fn set_temperature(temperature: f64) -> Self {
        Self::SetTemperature { temperature }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn update_provider(
        name: impl Into<String>,
        new_name: Option<String>,
        api_url: Option<String>,
        credential: ProviderCredentialUpdate,
        category: Option<ProviderCategory>,
        config: Option<String>,
    ) -> Self {
        Self::UpdateProvider {
            name: name.into(),
            new_name,
            api_url,
            credential,
            category,
            config,
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn update_config(model: Option<String>, thinking_level: Option<ThinkingLevel>) -> Self {
        Self::UpdateConfig {
            model,
            thinking_level,
        }
    }

    pub fn get_models() -> Self {
        Self::GetModels
    }

    pub fn set_model(model_id: impl Into<String>) -> Self {
        Self::SetModel {
            model_id: model_id.into(),
            provider: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #[test]
        fn serper_key_is_stored_and_cleared_by_one_message(api_key in proptest::option::of(any::<String>())) {
            let set = serde_json::to_value(ClientMessage::SetSerperKey { api_key: api_key.clone() }).unwrap();
            prop_assert_eq!(&set["type"], &serde_json::to_value("set_serper_key").unwrap());
            prop_assert_eq!(&set["payload"]["api_key"], &serde_json::to_value(&api_key).unwrap());
            let ClientMessage::SetSerperKey { api_key: actual } = serde_json::from_value(set).unwrap() else {
                return Err(TestCaseError::fail("expected set_serper_key"));
            };
            prop_assert_eq!(actual, api_key);
        }

        #[test]
        fn cage_settings_carry_every_policy_field(
            loopback in any::<bool>(), posture in any::<String>(),
            allowlist in proptest::collection::vec(any::<String>(), 0..8),
            dns in proptest::collection::vec(any::<String>(), 0..8),
            exec in proptest::collection::vec(any::<String>(), 0..8),
            protected in proptest::collection::vec(any::<String>(), 0..8),
            rules in proptest::collection::vec((any::<String>(), any::<bool>(), any::<bool>(), any::<bool>()), 0..8),
            pids in proptest::option::of(any::<u32>()), timeout in any::<u64>(),
            allow_host in any::<bool>(), default_guard in any::<bool>(),
            idle_mins in proptest::option::of(any::<u32>()),
        ) {
            let settings = CagePolicySettings {
                connect_loopback: loopback, net_posture: posture, net_allowlist: allowlist,
                net_dns: dns, exec_dirs: exec, protected_paths: protected,
                fs_rules: rules.into_iter().map(|(path, read, write, execute)| CageFsRule::new(path, read, write, execute)).collect(),
                pids_max: pids, timeout_secs: timeout,
                allow_unrestricted_host: allow_host,
                default_credential_guard: default_guard,
                unrestricted_idle_timeout_mins: idle_mins,
            };
            let message = ClientMessage::SetCageSettings { settings: settings.clone() };
            let value = serde_json::to_value(message).unwrap();
            prop_assert_eq!(&value["type"], &serde_json::to_value("set_cage_settings").unwrap());
            prop_assert_eq!(&value["payload"], &serde_json::to_value(&settings).unwrap());
            let ClientMessage::SetCageSettings { settings: actual } = serde_json::from_value(value).unwrap() else {
                return Err(TestCaseError::fail("expected cage settings"));
            };
            prop_assert_eq!(actual, settings);
        }
    }

    #[test]
    fn session_access_messages_roundtrip() {
        let policy = SessionAccessPolicy::full_host(HostAccessScope::SingleTurn, true);
        let set_msg = ClientMessage::SetSessionAccess {
            session_id: "s-1".into(),
            policy: policy.clone(),
        };
        let encoded = serde_json::to_value(&set_msg).unwrap();
        assert_eq!(encoded["type"], "set_session_access");
        let ClientMessage::SetSessionAccess {
            session_id,
            policy: decoded_policy,
        } = serde_json::from_value(encoded).unwrap()
        else {
            panic!("expected set_session_access");
        };
        assert_eq!(session_id, "s-1");
        assert_eq!(decoded_policy, policy);

        let host_msg = ClientMessage::NewHostSession {
            policy: Some(policy.clone()),
        };
        let encoded = serde_json::to_value(&host_msg).unwrap();
        assert_eq!(encoded["type"], "new_host_session");
        let ClientMessage::NewHostSession { policy: decoded } =
            serde_json::from_value(encoded).unwrap()
        else {
            panic!("expected new_host_session");
        };
        assert_eq!(decoded, Some(policy));
    }

    #[test]
    fn workspace_diff_request_roundtrips() {
        let request = ClientMessage::WorkspaceFileAction {
            action: crate::protocol::WorkspaceFileActionPayload::GetWorkspaceDiff {
                workspace_id: "ws-1".into(),
                session_id: Some("s-1".into()),
            },
        };
        let encoded = serde_json::to_value(&request).unwrap();
        assert_eq!(encoded["type"], "workspace_file_action");
        assert_eq!(encoded["payload"]["action"]["op"], "get_workspace_diff");
        assert_eq!(encoded["payload"]["action"]["args"]["workspace_id"], "ws-1");
        assert_eq!(encoded["payload"]["action"]["args"]["session_id"], "s-1");
        let ClientMessage::WorkspaceFileAction {
            action:
                crate::protocol::WorkspaceFileActionPayload::GetWorkspaceDiff {
                    workspace_id,
                    session_id,
                },
        } = serde_json::from_value(encoded).unwrap()
        else {
            panic!("expected get_workspace_diff");
        };
        assert_eq!(workspace_id, "ws-1");
        assert_eq!(session_id.as_deref(), Some("s-1"));

        // A workspace-wide diff omits `session_id` entirely.
        let raw = r#"{"type": "workspace_file_action",
                      "payload": {"action": {"op": "get_workspace_diff",
                                           "args": {"workspace_id": "ws-1"}}}}"#;
        let ClientMessage::WorkspaceFileAction {
            action:
                crate::protocol::WorkspaceFileActionPayload::GetWorkspaceDiff {
                    workspace_id,
                    session_id,
                },
        } = serde_json::from_str(raw).expect("decode a workspace-wide diff request")
        else {
            panic!("expected get_workspace_diff");
        };
        assert_eq!(workspace_id, "ws-1");
        assert!(session_id.is_none());
    }

    #[test]
    fn missing_or_null_serper_key_clears_it() {
        for raw in [
            r#"{"type":"set_serper_key","payload":{}}"#,
            r#"{"type":"set_serper_key","payload":{"api_key":null}}"#,
        ] {
            let decoded: ClientMessage = serde_json::from_str(raw).unwrap();
            assert!(matches!(
                decoded,
                ClientMessage::SetSerperKey { api_key: None }
            ));
        }
    }

    #[test]
    fn undo_messages_roundtrip() {
        let cases = vec![
            (
                "get_undo_history",
                ClientMessage::GetUndoHistory {
                    session_id: "s-1".into(),
                },
            ),
            (
                "undo_turn",
                ClientMessage::UndoTurn {
                    session_id: "s-1".into(),
                    turn_id: Some("turn-1".into()),
                    force: true,
                },
            ),
            (
                "undo_step",
                ClientMessage::UndoStep {
                    session_id: "s-1".into(),
                    step_id: 42,
                    force: false,
                },
            ),
            (
                "undo_file",
                ClientMessage::UndoFile {
                    session_id: "s-1".into(),
                    turn_id: "turn-1".into(),
                    rel_path: "src/lib.rs".into(),
                    force: false,
                },
            ),
            (
                "redo_turn",
                ClientMessage::RedoTurn {
                    session_id: "s-1".into(),
                    turn_id: None,
                    force: false,
                },
            ),
        ];

        for (expected_type, msg) in cases {
            let encoded = serde_json::to_value(&msg).unwrap();
            assert_eq!(encoded["type"], expected_type);
            let decoded: ClientMessage = serde_json::from_value(encoded).unwrap();
            assert_eq!(
                serde_json::to_value(&decoded).unwrap(),
                serde_json::to_value(&msg).unwrap()
            );
        }
    }
}
