use super::*;
use crate::settings_draft::{
    self, DraftField, SettingsDraft, SettingsField, parse_cage_pids, parse_cage_timeout,
    parse_unrestricted_idle_mins,
};
use crate::state::CompletionPing;

impl RiApp {
    pub(super) fn select_model(
        &mut self,
        model_id: String,
        provider: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.transport.send(ClientMessage::SetModel {
            model_id: model_id.clone(),
            provider,
        });
        self.dispatch(ChatAction::ModelChanged { model_id }, cx);
        self.dispatch(ChatAction::CloseMenus, cx);
        // The filter belongs to the opening it was typed in; a chosen model
        // must not leave a stale query behind the next time the menu opens.
        self.model_filter.update(cx, |input, cx| input.clear(cx));
    }

    pub(super) fn select_thinking(&mut self, level: ThinkingLevel, cx: &mut Context<Self>) {
        // A level belongs to a session. With none on screen the change is held
        // for the session about to arrive: sending it now would name whichever
        // session the connection still holds, and could move the reader there.
        match self.state.active_session_id.clone() {
            Some(session_id) if !self.has_pending_new_session() => {
                self.transport
                    .send(ClientMessage::SetThinkingLevel { level });
                self.dispatch(ChatAction::ThinkingLevelChanged { session_id, level }, cx);
            }
            _ => self.dispatch(
                ChatAction::SetPendingThinkingLevel { level: Some(level) },
                cx,
            ),
        }
        self.dispatch(ChatAction::CloseMenus, cx);
    }

    /// Save the selected address locally, then pass it directly to transport.
    pub(super) fn save_connection(&mut self, cx: &mut Context<Self>) {
        let result = (|| -> anyhow::Result<BootstrapConfig> {
            let backend =
                crate::platform::config::validate_backend(&self.backend_input.read(cx).text())?;
            let config = BootstrapConfig {
                backend: Some(backend),
                // Saving the address must not forget where the local server's
                // data lives.
                ..self.bootstrap.clone()
            };
            let token = self.token_input.read(cx).text();
            if !token.trim().is_empty() {
                CredentialStore::for_backend(&resolved_backend(&config)).set(token.trim())?;
            }
            crate::platform::config::save_connection(&config)?;
            Ok(config)
        })();
        match result {
            Ok(config) => {
                let changed_server = self.backend != resolved_backend(&config);
                let session_id = if changed_server {
                    None
                } else {
                    self.state.active_session_id.clone()
                };
                if changed_server {
                    self.state = AppState {
                        theme: self.state.theme,
                        frost: self.state.frost,
                        completion_ping: self.state.completion_ping,
                        page: self.state.page,
                        settings_section: self.state.settings_section,
                        ..Default::default()
                    };
                    self.session_bootstrapped = false;
                    self.pending_new_session = None;
                    self.pending_prompts.clear();
                    self.accumulators = Default::default();
                }
                self.backend = resolved_backend(&config);
                // The field now holds the saved spelling, not the typed one, so
                // a normalised URL does not stay "unsaved" forever.
                let saved_backend = self.backend.clone();
                self.backend_input
                    .update(cx, |input, cx| input.set_text(saved_backend, cx));
                self.bootstrap = config;
                self.creds = CredentialStore::for_backend(&self.backend);
                self.migration = self.creds.migration_status();
                self.token_input.update(cx, |input, cx| input.clear(cx));
                self.state.connection_error = None;
                self.transport.configure(self.bootstrap.clone());
                // Sessions belong to a server and must not be attached to a different gateway.
                self.transport.connect(session_id);
                self.dispatch(
                    ChatAction::SetStatus {
                        status: ConnectionStatus::Connecting,
                    },
                    cx,
                );
                self.settings_saved("Connection saved", cx);
            }
            Err(err) => {
                self.state.connection_error = Some(format!("{err:#}"));
                cx.notify();
            }
        }
    }

    /// Store or clear the Serper key. The reply is the server's `server_config`
    /// message, so the "configured" flag reflects what was actually persisted
    /// rather than what was typed.
    pub(super) fn save_serper_key(&mut self, cx: &mut Context<Self>) {
        let key = self.serper_key_input.read(cx).text();
        let key = key.trim().to_owned();
        self.serper_key_input
            .update(cx, |input, cx| input.clear(cx));
        self.transport.send(ClientMessage::SetSerperKey {
            api_key: (!key.is_empty()).then_some(key),
        });
        // The field is the draft: clearing it is the save as far as the page is
        // concerned, and the reply only confirms what was persisted.
        self.settings_saved("Serper key saved", cx);
    }

    pub(super) fn reconnect(&mut self, cx: &mut Context<Self>) {
        self.transport.connect(self.state.active_session_id.clone());
        self.dispatch(
            ChatAction::SetStatus {
                status: ConnectionStatus::Connecting,
            },
            cx,
        );
    }

    /// The confirmation a save earns: the footer's line, and the toast every
    /// other success in the app announces itself with.
    fn settings_saved(&mut self, message: &str, cx: &mut Context<Self>) {
        self.dispatch(ChatAction::SettingsSaved, cx);
        self.dispatch(
            ChatAction::PushToast {
                tone: ToastTone::Success,
                message: message.to_string(),
            },
            cx,
        );
    }

    /// The page's draft: every editable field as it is now, beside the value
    /// last saved. Nothing is stored — the inputs are the draft, which is why it
    /// survives a section switch.
    pub(super) fn settings_draft(&self, cx: &App) -> SettingsDraft {
        let policy = &self.state.cage_policy;
        let text = |input: &Entity<TextInput>| input.read(cx).text();
        let loopback = |on: bool| if on { "on" } else { "off" }.to_string();
        SettingsDraft::new([
            DraftField::new(
                SettingsField::BackendUrl,
                text(&self.backend_input),
                self.backend.clone(),
            ),
            // A secret is saved by clearing its field, so an empty field is what
            // "saved" looks like.
            DraftField::new(SettingsField::AuthToken, text(&self.token_input), ""),
            DraftField::new(SettingsField::SerperKey, text(&self.serper_key_input), ""),
            DraftField::new(
                SettingsField::NetAllowlist,
                text(&self.cage_net_allowlist_input),
                settings_draft::saved_list(&policy.net_allowlist),
            ),
            DraftField::new(
                SettingsField::NetDns,
                text(&self.cage_net_dns_input),
                settings_draft::saved_list(&policy.net_dns),
            ),
            DraftField::new(
                SettingsField::ExecDirs,
                text(&self.cage_exec_dirs_input),
                settings_draft::saved_list(&policy.exec_dirs),
            ),
            DraftField::new(
                SettingsField::ProtectedPaths,
                text(&self.cage_protected_paths_input),
                settings_draft::saved_list(&policy.protected_paths),
            ),
            DraftField::new(
                SettingsField::PidLimit,
                text(&self.cage_pids_input),
                settings_draft::saved_pids(policy.pids_max),
            ),
            DraftField::new(
                SettingsField::CommandTimeout,
                text(&self.cage_timeout_input),
                settings_draft::saved_timeout(policy.timeout_secs),
            ),
            // The loopback switch is state rather than text, but it is still a
            // draft until the section is saved.
            DraftField::new(
                SettingsField::ConnectLoopback,
                loopback(self.state.cage_connect_loopback),
                loopback(policy.connect_loopback),
            ),
            DraftField::new(
                SettingsField::AllowUnrestrictedHost,
                loopback(self.state.cage_allow_unrestricted_host),
                loopback(policy.allow_unrestricted_host),
            ),
            DraftField::new(
                SettingsField::DefaultCredentialGuard,
                loopback(self.state.cage_default_credential_guard),
                loopback(policy.default_credential_guard),
            ),
            DraftField::new(
                SettingsField::UnrestrictedIdleMins,
                text(&self.cage_idle_timeout_input),
                settings_draft::saved_idle_mins(policy.unrestricted_idle_timeout_mins),
            ),
        ])
    }

    /// The draft as the page draws it: a field the reader has left, or one a
    /// refused save asked about, is due a message.
    pub(super) fn settings_draft_in(&self, window: &Window, cx: &App) -> SettingsDraft {
        let asked = self.state.settings_save_attempted;
        self.settings_draft(cx).marking_left(|field| {
            asked
                || self
                    .settings_field_input(field)
                    .is_some_and(|input| !input.read(cx).focus_handle(cx).is_focused(window))
        })
    }

    /// The field's own text box, where it has one. Toggle switches do not.
    fn settings_field_input(&self, field: SettingsField) -> Option<&Entity<TextInput>> {
        Some(match field {
            SettingsField::BackendUrl => &self.backend_input,
            SettingsField::AuthToken => &self.token_input,
            SettingsField::SerperKey => &self.serper_key_input,
            SettingsField::NetAllowlist => &self.cage_net_allowlist_input,
            SettingsField::NetDns => &self.cage_net_dns_input,
            SettingsField::ExecDirs => &self.cage_exec_dirs_input,
            SettingsField::ProtectedPaths => &self.cage_protected_paths_input,
            SettingsField::PidLimit => &self.cage_pids_input,
            SettingsField::CommandTimeout => &self.cage_timeout_input,
            SettingsField::UnrestrictedIdleMins => &self.cage_idle_timeout_input,
            SettingsField::ConnectLoopback
            | SettingsField::AllowUnrestrictedHost
            | SettingsField::DefaultCredentialGuard => return None,
        })
    }

    /// Put the current section's fields back to what is saved.
    ///
    /// Only the section on screen: a draft in another section is the reader's,
    /// and its dot says it is still there.
    pub(super) fn discard_settings(&mut self, cx: &mut Context<Self>) {
        let policy = self.state.cage_policy.clone();
        match self.state.settings_section {
            SettingsSection::General => {
                let backend = self.backend.clone();
                self.backend_input
                    .update(cx, |input, cx| input.set_text(backend, cx));
                self.token_input.update(cx, |input, cx| input.clear(cx));
                self.serper_key_input
                    .update(cx, |input, cx| input.clear(cx));
                // An error from the refused save goes with the draft it was
                // about.
                self.state.connection_error = None;
            }
            SettingsSection::Development => {
                self.fill_cage_inputs(&policy, cx);
                self.dispatch(
                    ChatAction::SetCageSettings {
                        connect_loopback: policy.connect_loopback,
                    },
                    cx,
                );
                self.dispatch(
                    ChatAction::SetCageHostSettings {
                        allow_unrestricted_host: policy.allow_unrestricted_host,
                        default_credential_guard: policy.default_credential_guard,
                    },
                    cx,
                );
                self.dispatch(ChatAction::SetCageNotice { notice: None }, cx);
            }
            SettingsSection::Providers | SettingsSection::Audit => {}
        }
        self.dispatch(ChatAction::DiscardSettings, cx);
    }

    /// Save the section on screen: the footer's button and ⌘S both land here.
    ///
    /// A section with a field that cannot be saved is not saved. The footer
    /// already says why and the field says where, so this only marks the
    /// messages as due.
    pub(super) fn save_settings_section(&mut self, cx: &mut Context<Self>) {
        let section = self.state.settings_section;
        let draft = self.settings_draft(cx);
        if draft.blocker(section).is_some() {
            self.dispatch(ChatAction::SettingsSaveBlocked, cx);
            return;
        }
        match section {
            SettingsSection::General => {
                if draft.is_dirty(SettingsField::BackendUrl)
                    || draft.is_dirty(SettingsField::AuthToken)
                {
                    self.save_connection(cx);
                }
                if draft.is_dirty(SettingsField::SerperKey) {
                    self.save_serper_key(cx);
                }
            }
            SettingsSection::Development => self.save_cage_settings(cx),
            SettingsSection::Providers | SettingsSection::Audit => {}
        }
    }

    /// ⌘S. Bounded to the settings page: elsewhere the key belongs to whatever
    /// the reader is doing, and nothing here writes a file it does not own.
    pub(super) fn save_settings(
        &mut self,
        _: &SaveSettings,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.state.page == AppPage::Settings {
            self.save_settings_section(cx);
        }
    }

    pub(super) fn set_default_thinking(&mut self, level: ThinkingLevel, cx: &mut Context<Self>) {
        self.transport.send(ClientMessage::UpdateConfig {
            model: None,
            thinking_level: Some(level),
        });
        self.dispatch(
            ChatAction::ServerConfigLoaded {
                default_model: self.state.default_model.clone(),
                default_thinking_level: level,
                serper_configured: self.state.serper_configured,
            },
            cx,
        );
    }

    pub(super) fn set_default_model(&mut self, model_id: String, cx: &mut Context<Self>) {
        self.transport.send(ClientMessage::UpdateConfig {
            model: Some(model_id.clone()),
            thinking_level: None,
        });
        self.dispatch(
            ChatAction::ServerConfigLoaded {
                default_model: model_id,
                default_thinking_level: self.state.default_thinking_level,
                serper_configured: self.state.serper_configured,
            },
            cx,
        );
    }

    pub(super) fn set_net_posture(&mut self, posture: NetPosture, cx: &mut Context<Self>) {
        self.transport
            .send(ClientMessage::SetNetPosture { posture });
        self.dispatch(ChatAction::SetNetPosture { posture }, cx);
    }

    /// Persist the cage-policy defaults. These are server settings: the running
    /// cage config is updated without a restart, so they only apply to sessions
    /// provisioned afterwards.
    pub(super) fn save_cage_settings(&mut self, cx: &mut Context<Self>) {
        let mut settings = self.state.cage_policy.clone();
        settings.connect_loopback = self.state.cage_connect_loopback;
        settings.allow_unrestricted_host = self.state.cage_allow_unrestricted_host;
        settings.default_credential_guard = self.state.cage_default_credential_guard;
        settings.net_posture = self.state.net_posture.as_str().to_string();
        settings.net_allowlist = cage_list(&self.cage_net_allowlist_input.read(cx).text());
        settings.net_dns = cage_list(&self.cage_net_dns_input.read(cx).text());
        settings.exec_dirs = cage_list(&self.cage_exec_dirs_input.read(cx).text());
        settings.protected_paths = cage_list(&self.cage_protected_paths_input.read(cx).text());
        settings.pids_max = match parse_cage_pids(&self.cage_pids_input.read(cx).text()) {
            Ok(value) => value,
            Err(message) => {
                self.dispatch(
                    ChatAction::SetCageNotice {
                        notice: Some(message),
                    },
                    cx,
                );
                return;
            }
        };
        settings.timeout_secs = match parse_cage_timeout(&self.cage_timeout_input.read(cx).text()) {
            Ok(value) => value,
            Err(message) => {
                self.dispatch(
                    ChatAction::SetCageNotice {
                        notice: Some(message),
                    },
                    cx,
                );
                return;
            }
        };
        settings.unrestricted_idle_timeout_mins =
            match parse_unrestricted_idle_mins(&self.cage_idle_timeout_input.read(cx).text()) {
                Ok(value) => value,
                Err(message) => {
                    self.dispatch(
                        ChatAction::SetCageNotice {
                            notice: Some(message),
                        },
                        cx,
                    );
                    return;
                }
            };
        self.transport.send(ClientMessage::SetCageSettings {
            settings: settings.clone(),
        });
        self.dispatch(ChatAction::CageSettingsLoaded { settings }, cx);
        // The saved copy is what the fields are compared against, so this is
        // also what clears the dots and the footer.
        self.settings_saved("Development settings saved", cx);
    }

    /// Put the server-owned defaults into the editor fields. Called when the
    /// server sends its settings and whenever the Development section opens.
    pub(super) fn fill_cage_inputs(
        &mut self,
        settings: &ri_sdk::protocol::CagePolicySettings,
        cx: &mut Context<Self>,
    ) {
        let allowlist = settings.net_allowlist.join(", ");
        let dns = settings.net_dns.join(", ");
        let exec_dirs = settings.exec_dirs.join(", ");
        let protected = settings.protected_paths.join(", ");
        let pids = settings.pids_max.map(|v| v.to_string()).unwrap_or_default();
        let timeout = if settings.timeout_secs == 0 {
            String::new()
        } else {
            settings.timeout_secs.to_string()
        };
        let idle_mins = settings_draft::saved_idle_mins(settings.unrestricted_idle_timeout_mins);
        self.cage_net_allowlist_input
            .update(cx, |input, cx| input.set_text(allowlist, cx));
        self.cage_net_dns_input
            .update(cx, |input, cx| input.set_text(dns, cx));
        self.cage_exec_dirs_input
            .update(cx, |input, cx| input.set_text(exec_dirs, cx));
        self.cage_protected_paths_input
            .update(cx, |input, cx| input.set_text(protected, cx));
        self.cage_pids_input
            .update(cx, |input, cx| input.set_text(pids, cx));
        self.cage_timeout_input
            .update(cx, |input, cx| input.set_text(timeout, cx));
        self.cage_idle_timeout_input
            .update(cx, |input, cx| input.set_text(idle_mins, cx));
    }

    pub(super) fn add_cage_rule(&mut self, cx: &mut Context<Self>) {
        let path = self.cage_rule_path_input.read(cx).text().trim().to_string();
        if path.is_empty() {
            self.dispatch(
                ChatAction::SetCageNotice {
                    notice: Some("A rule path is required".into()),
                },
                cx,
            );
            return;
        }
        if !path.starts_with('/') {
            self.dispatch(
                ChatAction::SetCageNotice {
                    notice: Some("Rule paths must be absolute".into()),
                },
                cx,
            );
            return;
        }
        let mut rules = self.state.cage_policy.fs_rules.clone();
        if rules.iter().any(|rule| rule.path == path) {
            self.dispatch(
                ChatAction::SetCageNotice {
                    notice: Some("That path already has a rule".into()),
                },
                cx,
            );
            return;
        }
        rules.push(ri_sdk::protocol::CageFsRule::new(path, true, false, false));
        self.cage_rule_path_input
            .update(cx, |input, cx| input.clear(cx));
        self.dispatch(ChatAction::SetCageNotice { notice: None }, cx);
        self.dispatch(ChatAction::SetCageRules { rules }, cx);
    }

    pub(super) fn update_cage_rule(
        &mut self,
        index: usize,
        rule: ri_sdk::protocol::CageFsRule,
        cx: &mut Context<Self>,
    ) {
        let mut rules = self.state.cage_policy.fs_rules.clone();
        let Some(slot) = rules.get_mut(index) else {
            return;
        };
        *slot = rule;
        self.dispatch(ChatAction::SetCageNotice { notice: None }, cx);
        self.dispatch(ChatAction::SetCageRules { rules }, cx);
    }

    pub(super) fn remove_cage_rule(&mut self, index: usize, cx: &mut Context<Self>) {
        let mut rules = self.state.cage_policy.fs_rules.clone();
        if index >= rules.len() {
            return;
        }
        rules.remove(index);
        self.dispatch(ChatAction::SetCageNotice { notice: None }, cx);
        self.dispatch(ChatAction::SetCageRules { rules }, cx);
    }

    /// Turn the finished-turn ping on or off. The choice is device-local, so
    /// it is written next to the connection pointer rather than sent to the
    /// server; a failed write still leaves this sitting working.
    pub(super) fn set_completion_ping(&mut self, ping: CompletionPing, cx: &mut Context<Self>) {
        self.dispatch(ChatAction::SetCompletionPing { ping }, cx);
        let prefs = crate::platform::DesktopPrefs {
            completion_ping: ping,
        };
        if let Err(error) = prefs.save_to(&self.prefs_path) {
            tracing::warn!("could not save desktop preferences: {error:#}");
        }
    }

    /// Local toggle for the loopback setting; `save_cage_settings` persists it.
    pub(super) fn set_cage_loopback(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.dispatch(
            ChatAction::SetCageSettings {
                connect_loopback: enabled,
            },
            cx,
        );
    }

    /// Local toggle for the server-level Full Computer mode gate; Save persists it.
    pub(super) fn set_cage_allow_unrestricted_host(
        &mut self,
        enabled: bool,
        cx: &mut Context<Self>,
    ) {
        let default_credential_guard = self.state.cage_default_credential_guard;
        self.dispatch(
            ChatAction::SetCageHostSettings {
                allow_unrestricted_host: enabled,
                default_credential_guard,
            },
            cx,
        );
    }

    /// Local toggle for pre-selecting Credential Guard in Full Computer mode; Save persists it.
    pub(super) fn set_cage_default_credential_guard(
        &mut self,
        enabled: bool,
        cx: &mut Context<Self>,
    ) {
        let allow_unrestricted_host = self.state.cage_allow_unrestricted_host;
        self.dispatch(
            ChatAction::SetCageHostSettings {
                allow_unrestricted_host,
                default_credential_guard: enabled,
            },
            cx,
        );
    }

    /// Commit a per-session execution access policy to the server and close the popover.
    pub(super) fn apply_session_access(
        &mut self,
        policy: ri_sdk::protocol::SessionAccessPolicy,
        cx: &mut Context<Self>,
    ) {
        let Some(session_id) = self.state.active_session_id.clone() else {
            self.dispatch(ChatAction::CloseMenus, cx);
            return;
        };
        let label = match policy.mode {
            ri_sdk::protocol::SessionAccessMode::Workspace => "Re-locked session to Workspace Cage",
            ri_sdk::protocol::SessionAccessMode::Custom => "Updated session to Custom Access",
            ri_sdk::protocol::SessionAccessMode::FullHost => {
                if policy.credential_guard {
                    "Full Computer access enabled (Credential Guard on)"
                } else {
                    "Full Computer access enabled (unrestricted host)"
                }
            }
        };
        self.transport
            .send(ClientMessage::SetSessionAccess { session_id, policy });
        self.dispatch(ChatAction::CloseMenus, cx);
        self.dispatch(
            ChatAction::PushToast {
                tone: ToastTone::Info,
                message: label.to_string(),
            },
            cx,
        );
    }

    /// Immediately re-lock the active session back to Workspace Cage.
    pub(super) fn relock_session_access(&mut self, cx: &mut Context<Self>) {
        self.apply_session_access(ri_sdk::protocol::SessionAccessPolicy::workspace(), cx);
    }

    /// Add the path typed in the Custom Access popover's input to `access_draft.extra_fs_rules`.
    pub(super) fn add_access_draft_rule(&mut self, cx: &mut Context<Self>) {
        let raw = self
            .access_rule_path_input
            .read(cx)
            .text()
            .trim()
            .to_string();
        if raw.is_empty() {
            return;
        }
        let expanded = if raw == "~" {
            dirs::home_dir()
                .map(|p| p.to_string_lossy().to_string())
                .unwrap_or(raw)
        } else if let Some(rest) = raw.strip_prefix("~/") {
            dirs::home_dir()
                .map(|p| p.join(rest).to_string_lossy().to_string())
                .unwrap_or(raw)
        } else {
            raw
        };
        if !expanded.starts_with('/') {
            self.dispatch(
                ChatAction::PushToast {
                    tone: ToastTone::Error,
                    message: "Path must be absolute (e.g. /opt/data or ~/Desktop)".into(),
                },
                cx,
            );
            return;
        }
        let mut policy = self.state.access_draft.clone();
        policy.mode = ri_sdk::protocol::SessionAccessMode::Custom;
        if !policy.extra_fs_rules.iter().any(|r| r.path == expanded) {
            policy
                .extra_fs_rules
                .push(ri_sdk::protocol::CageFsRule::new(
                    expanded, true, true, false,
                ));
        }
        self.access_rule_path_input
            .update(cx, |input, cx| input.clear(cx));
        self.dispatch(ChatAction::SetAccessDraft { policy }, cx);
    }

    /// Start a new session directly in Full Computer mode (cwd = `$HOME`).
    pub(super) fn new_host_session(&mut self, cx: &mut Context<Self>) {
        let guard = self.state.cage_policy.default_credential_guard;
        let policy = ri_sdk::protocol::SessionAccessPolicy::full_host(
            ri_sdk::protocol::HostAccessScope::Session,
            guard,
        );
        self.begin_pending_new_session();
        self.transport.send(ClientMessage::NewHostSession {
            policy: Some(policy),
        });
        self.dispatch(
            ChatAction::SetPage {
                page: AppPage::Chat,
            },
            cx,
        );
    }

    pub(super) fn open_zed(&mut self, cx: &mut Context<Self>) {
        let root = self
            .state
            .active_workspace_id
            .as_ref()
            .and_then(|id| self.state.workspaces.iter().find(|w| &w.id == id))
            .map(|w| w.root_dir.clone())
            .filter(|p| !p.is_empty());
        let Some(root) = root else {
            self.dispatch(
                ChatAction::SetZedNotice {
                    notice: Some("No workspace folder to open in Zed".into()),
                },
                cx,
            );
            return;
        };
        let result = open_workspace_in_zed(&root);
        if result.ok {
            self.dispatch(
                ChatAction::SetZedNotice {
                    notice: Some(format!("Opened {root} in Zed")),
                },
                cx,
            );
        } else {
            self.dispatch(
                ChatAction::SetZedNotice {
                    notice: Some(result.error.unwrap_or_else(|| "Failed to open Zed".into())),
                },
                cx,
            );
        }
    }

    pub(super) fn toggle_artifact_panel(&mut self, cx: &mut Context<Self>) {
        let Some(sid) = self.state.active_session_id.clone() else {
            return;
        };
        if self
            .state
            .current_session()
            .and_then(|s| s.artifact.as_ref())
            .is_some()
        {
            self.dispatch(ChatAction::ArtifactClose { session_id: sid }, cx);
        } else if let Some(last) = self
            .state
            .current_session()
            .and_then(|s| s.last_artifact.clone())
        {
            self.dispatch(
                ChatAction::ArtifactOpen {
                    session_id: sid,
                    title: last.title,
                    content: last.content,
                    evidence: Some(last.evidence),
                },
                cx,
            );
        }
    }

    pub(super) fn toggle_pdf_panel(&mut self, cx: &mut Context<Self>) {
        let Some(sid) = self.state.active_session_id.clone() else {
            return;
        };
        if self
            .state
            .current_session()
            .and_then(|s| s.pdf_panel.as_ref())
            .is_some()
        {
            self.dispatch(ChatAction::PdfClose { session_id: sid }, cx);
        } else if let Some(last) = self
            .state
            .current_session()
            .and_then(|s| s.last_pdf.clone())
        {
            self.dispatch(
                ChatAction::PdfOpen {
                    session_id: sid,
                    path: last.path,
                },
                cx,
            );
        }
    }

    pub(super) fn toggle_browser_panel(&mut self, cx: &mut Context<Self>) {
        let Some(sid) = self.state.active_session_id.clone() else {
            return;
        };
        if self
            .state
            .current_session()
            .and_then(|s| s.browser_panel.as_ref())
            .is_some()
        {
            self.dispatch(ChatAction::BrowserClose { session_id: sid }, cx);
        } else {
            self.dispatch(
                ChatAction::BrowserOpen {
                    session_id: sid,
                    url: "about:blank".into(),
                    title: "Browser".into(),
                },
                cx,
            );
        }
    }
}

fn cage_list(text: &str) -> Vec<String> {
    text.split([',', '\n'])
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .collect()
}

#[cfg(test)]
mod cage_editor_tests {
    use super::cage_list;

    #[test]
    fn editor_lists_accept_commas_newlines_and_trim_whitespace() {
        assert_eq!(
            cage_list(" 10.0.0.0/8,\n2001:db8::/32 , ,"),
            vec!["10.0.0.0/8", "2001:db8::/32"]
        );
        assert!(cage_list(" , \n ").is_empty());
    }
}
