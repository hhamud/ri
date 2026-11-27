//! Provider setup, credential editing, catalogs, and login for the native GUI.
//! Transport and OS/network login effects are injected; handlers own the state.
use crate::{
    components::TextInput,
    platform::supergrok::SuperGrokOutcome,
    theme::{FONT_SANS, Theme, ThemeId},
};
use gpui::{AppContext, Context, Entity, FontWeight, IntoElement, Render, Window, div, prelude::*};
use ri_sdk::{
    config::{OAuthStatus, ProviderCategory, ProviderCredentialKind, ProviderSummary},
    protocol::{ClientMessage, ErrorCode, ProviderCredentialUpdate, ServerMessage},
};
use std::{
    collections::HashMap,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Choice {
    OpenAi,
    Grok,
    Custom,
}
impl Choice {
    fn metadata(self) -> (&'static str, &'static str, &'static str, &'static str) {
        match self {
            Self::OpenAi => (
                "choice-openai",
                "OpenAI",
                "openai",
                "https://api.openai.com/v1",
            ),
            Self::Grok => ("choice-grok", "Grok", "supergrok", "https://api.x.ai/v1"),
            Self::Custom => ("choice-custom", "Custom", "", ""),
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoginMethod {
    Browser,
    Import,
    Paste,
    OpenAi,
}
pub struct LoginRequest {
    pub id: u64,
    pub method: LoginMethod,
    pub paste: String,
    pub cancel: Arc<AtomicBool>,
    pub paste_rx: mpsc::Receiver<String>,
}
pub type LoginEffect = Rc<dyn Fn(LoginRequest) -> async_channel::Receiver<SuperGrokOutcome>>;
/// Only external browser, local session-file reads and HTTP exchange are faked in tests.
pub fn native_login_effect() -> LoginEffect {
    Rc::new(|request| {
        let (tx, rx) = async_channel::bounded(1);
        std::thread::spawn(move || {
            let outcome = match request.method {
                LoginMethod::Browser => {
                    crate::platform::supergrok::login_blocking(request.paste_rx, request.cancel)
                }
                LoginMethod::Import => crate::platform::supergrok::import_grok_session_blocking(),
                LoginMethod::Paste => {
                    crate::platform::supergrok::redeem_standalone_blocking(request.paste)
                }
                LoginMethod::OpenAi => crate::platform::openai::login_blocking(request.cancel),
            };
            let _ = tx.send_blocking(outcome);
        });
        rx
    })
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Phase {
    Idle,
    Login(u64),
    Saving(String),
}
#[derive(Clone)]
pub(super) enum Action {
    Choose(Choice),
    Save,
    Edit(String),
    CancelEdit,
    Clear,
    Login(LoginMethod),
    CancelLogin,
    Refresh(String),
    Remove(String),
    CancelRemove,
    ConfirmRemove,
}

mod render;

pub struct ProviderPanel {
    theme: Theme,
    choice: Choice,
    name: Entity<TextInput>,
    url: Entity<TextInput>,
    key: Entity<TextInput>,
    paste: Entity<TextInput>,
    search: Entity<TextInput>,
    providers: Vec<ProviderSummary>,
    phase: Phase,
    next_id: u64,
    notice: Option<String>,
    error: Option<String>,
    editing: Option<String>,
    deleting: Option<String>,
    clear: bool,
    refresh: HashMap<String, &'static str>,
    cancel: Option<Arc<AtomicBool>>,
    paste_tx: Option<mpsc::Sender<String>>,
    /// Ask for a model catalog after this credential save. The live server
    /// replaces the provider row and drops the cached catalog when it does.
    refresh_after_save: bool,
    login_choice: Option<Choice>,
    send: Rc<dyn Fn(ClientMessage)>,
    login: LoginEffect,
}
impl ProviderPanel {
    pub fn new(
        cx: &mut Context<Self>,
        send: Rc<dyn Fn(ClientMessage)>,
        login: LoginEffect,
    ) -> Self {
        let theme = Theme::get(ThemeId::Nord);
        let panel = Self {
            theme,
            choice: Choice::Custom,
            name: cx.new(|cx| TextInput::new(cx, "Connection name", theme, "setup-name").compact()),
            url: cx.new(|cx| {
                TextInput::new(cx, "https://api.example.com/v1", theme, "setup-url").compact()
            }),
            key: cx
                .new(|cx| TextInput::new(cx, "API key (optional)", theme, "setup-key").compact()),
            paste: cx.new(|cx| {
                TextInput::new(
                    cx,
                    "API key, refresh token or callback URL",
                    theme,
                    "setup-paste",
                )
                .compact()
            }),
            search: cx.new(|cx| {
                TextInput::new(cx, "Search connections", theme, "setup-search").compact()
            }),
            providers: vec![],
            phase: Phase::Idle,
            next_id: 0,
            notice: None,
            error: None,
            editing: None,
            deleting: None,
            clear: false,
            refresh: HashMap::new(),
            cancel: None,
            paste_tx: None,
            refresh_after_save: false,
            login_choice: None,
            send,
            login,
        };
        for input in [
            &panel.name,
            &panel.url,
            &panel.key,
            &panel.paste,
            &panel.search,
        ] {
            cx.observe(input, |_, _, cx| cx.notify()).detach();
        }
        panel
    }
    pub fn set_theme(&mut self, theme: Theme, cx: &mut Context<Self>) {
        self.theme = theme;
        for input in [&self.name, &self.url, &self.key, &self.paste, &self.search] {
            input.update(cx, |input, _| input.set_theme(theme));
        }
        cx.notify();
    }
    pub fn receive(&mut self, message: &ServerMessage, cx: &mut Context<Self>) {
        match message {
            ServerMessage::ProvidersList { providers } => self.providers = providers.clone(),
            ServerMessage::ProviderAdded { name } if self.phase == Phase::Saving(name.clone()) => {
                self.phase = Phase::Idle;
                self.notice = Some(format!("{name} saved. Models are being discovered."));
                self.error = None;
                self.editing = None;
                self.clear = false;
                self.key.update(cx, |i, cx| i.clear(cx));
                self.paste.update(cx, |i, cx| i.clear(cx));
                if self.refresh_after_save {
                    self.refresh_after_save = false;
                    (self.send)(ClientMessage::RefreshModels {
                        provider_name: Some(name.clone()),
                    });
                }
            }
            ServerMessage::ProviderRemoved { name } => {
                self.providers.retain(|p| p.name != *name);
                self.refresh.remove(name);
                if self.deleting.as_deref() == Some(name) {
                    self.deleting = None;
                }
                if self.editing.as_deref() == Some(name) {
                    self.cancel_edit(cx);
                }
            }
            ServerMessage::ProviderModelsRefreshed {
                provider_name,
                models,
            } => {
                if let Some(p) = self.providers.iter_mut().find(|p| p.name == *provider_name) {
                    p.cached_model_count = models.len() as u32;
                }
                self.refresh.insert(provider_name.clone(), "Models updated");
            }
            ServerMessage::Error {
                code: ErrorCode::ProviderError,
                message,
                ..
            } => {
                if matches!(self.phase, Phase::Saving(_)) {
                    self.phase = Phase::Idle;
                    self.refresh_after_save = false;
                }
                self.error = Some(message.clone());
                self.notice = None;
                for status in self.refresh.values_mut() {
                    if *status == "Refreshing…" {
                        *status = "Refresh failed";
                    }
                }
            }
            _ => return,
        }
        cx.notify();
    }
    fn status(&self, provider: &ProviderSummary) -> String {
        let credential = match (
            provider.has_credential(),
            provider.credential_kind,
            provider.oauth_status,
        ) {
            (
                true,
                ProviderCredentialKind::OAuth,
                Some(OAuthStatus::Expired | OAuthStatus::ReauthRequired),
            ) => "Sign in again",
            (true, ProviderCredentialKind::OAuth, Some(OAuthStatus::Expiring)) => {
                "Session expiring"
            }
            (true, ProviderCredentialKind::OAuth, _) => "Signed in",
            (true, ProviderCredentialKind::ApiKey, _)
                if ri_sdk::config::is_openai_endpoint(&provider.api_url) =>
            {
                "Sign in with OpenAI"
            }
            (true, ProviderCredentialKind::ApiKey, _) => "API key saved",
            _ => "No saved credential",
        };
        format!("{credential} · {} models", provider.cached_model_count)
    }
    pub fn select(&mut self, choice: Choice, cx: &mut Context<Self>) {
        if self.phase != Phase::Idle {
            return;
        }
        self.choice = choice;
        let (_, _, name, url) = choice.metadata();
        self.name.update(cx, |i, cx| i.set_text(name, cx));
        self.url.update(cx, |i, cx| i.set_text(url, cx));
        self.key.update(cx, |i, cx| i.clear(cx));
        self.paste.update(cx, |i, cx| i.clear(cx));
        self.editing = None;
        self.clear = false;
        self.error = None;
        self.notice = None;
        cx.notify();
    }
    fn save(&mut self, cx: &mut Context<Self>) {
        if self.phase != Phase::Idle {
            return;
        }
        let name = self.name.read(cx).text().trim().to_string();
        let api_url = self.url.read(cx).text().trim().to_string();
        let key = self.key.read(cx).text().trim().to_string();
        let error = if name.is_empty() {
            Some("Enter a connection name.")
        } else if ri_sdk::config::is_openai_endpoint(&api_url) {
            Some("Use Sign in with OpenAI to connect your ChatGPT subscription.")
        } else if !url::Url::parse(&api_url)
            .is_ok_and(|url| matches!(url.scheme(), "http" | "https") && url.host_str().is_some())
        {
            Some("Enter a valid API URL starting with http:// or https://.")
        } else if self.clear && !key.is_empty() {
            Some("Choose either a replacement key or clear the saved credential.")
        } else if self.editing.is_none() && self.providers.iter().any(|p| p.name == name) {
            Some("This name is already in use. Edit the saved connection or choose another name.")
        } else {
            None
        };
        if let Some(error) = error {
            self.error = Some(error.into());
            cx.notify();
            return;
        }
        let api_key = (!key.is_empty()).then_some(key);
        let message = if let Some(original) = &self.editing {
            let category = self
                .providers
                .iter()
                .find(|p| p.name == *original)
                .map(|p| p.category);
            let credential = if self.clear {
                ProviderCredentialUpdate::Clear
            } else if let Some(api_key) = api_key.clone() {
                ProviderCredentialUpdate::SetApiKey { api_key }
            } else {
                ProviderCredentialUpdate::Keep
            };
            ClientMessage::update_provider(
                original,
                (name != *original).then_some(name.clone()),
                Some(api_url),
                credential,
                category,
                None,
            )
        } else {
            ClientMessage::AddProvider {
                name: name.clone(),
                api_url,
                api_key,
                category: ProviderCategory::Llm,
                config: None,
                oauth: None,
            }
        };
        (self.send)(message);
        self.refresh_after_save = false;
        self.phase = Phase::Saving(name);
        self.error = None;
        self.notice = Some("Saving connection…".into());
        cx.notify();
    }
    fn edit(&mut self, name: String, cx: &mut Context<Self>) {
        if self.phase != Phase::Idle {
            return;
        }
        let Some(provider) = self.providers.iter().find(|p| p.name == name) else {
            return;
        };
        self.name.update(cx, |i, cx| i.set_text(&provider.name, cx));
        self.url
            .update(cx, |i, cx| i.set_text(&provider.api_url, cx));
        self.key.update(cx, |i, cx| i.clear(cx));
        self.choice = if ri_sdk::config::is_openai_endpoint(&provider.api_url) {
            Choice::OpenAi
        } else {
            [Choice::OpenAi, Choice::Grok]
                .into_iter()
                .find(|choice| choice.metadata().3 == provider.api_url.trim_end_matches('/'))
                .unwrap_or(Choice::Custom)
        };
        self.editing = Some(name);
        self.clear = false;
        self.error = None;
        self.notice = None;
        cx.notify();
    }
    fn cancel_edit(&mut self, cx: &mut Context<Self>) {
        if self.phase != Phase::Idle {
            return;
        }
        self.select(Choice::Custom, cx);
    }
    fn start_login(&mut self, method: LoginMethod, cx: &mut Context<Self>) {
        if let Phase::Login(_) = self.phase {
            if method == LoginMethod::Paste {
                let paste = self.paste.read(cx).text();
                if paste.trim().is_empty() {
                    self.error = Some("Paste the callback URL or API key first.".into());
                } else if let Some(tx) = &self.paste_tx {
                    let _ = tx.send(paste);
                }
                cx.notify();
            }
            return;
        }
        if self.phase != Phase::Idle {
            return;
        }
        let paste = self.paste.read(cx).text();
        if method == LoginMethod::Paste && paste.trim().is_empty() {
            self.error = Some("Paste an API key or Grok refresh token first.".into());
            cx.notify();
            return;
        }
        self.next_id += 1;
        let id = self.next_id;
        let cancel = Arc::new(AtomicBool::new(false));
        let (tx, paste_rx) = mpsc::channel();
        self.cancel = Some(cancel.clone());
        self.paste_tx = Some(tx);
        self.login_choice = Some(match method {
            LoginMethod::OpenAi => Choice::OpenAi,
            _ => Choice::Grok,
        });
        self.phase = Phase::Login(id);
        self.error = None;
        self.notice = Some(match method {
            LoginMethod::Browser => "Your browser will open so it can autofill your Grok account. It redirects back here and RI saves the connection.",
            LoginMethod::Import => "Reading the Grok login on this machine…",
            LoginMethod::Paste => "Connecting with the pasted credential…",
            LoginMethod::OpenAi => "Your browser will open so you can sign in with OpenAI. It redirects back here and RI saves the connection.",
        }.into());
        let result = (self.login)(LoginRequest {
            id,
            method,
            paste,
            cancel,
            paste_rx,
        });
        cx.spawn(async move |this, cx| {
            if let Ok(outcome) = result.recv().await {
                this.update(cx, |panel, cx| panel.complete_login(id, outcome, cx))
                    .ok();
            }
        })
        .detach();
        cx.notify();
    }
    fn cancel_login(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.phase, Phase::Login(_)) {
            return;
        }
        if let Some(cancel) = self.cancel.take() {
            cancel.store(true, Ordering::Release);
        }
        self.paste_tx = None;
        self.login_choice = None;
        self.phase = Phase::Idle;
        self.notice = Some("Login cancelled. You can try again.".into());
        self.paste.update(cx, |i, cx| i.clear(cx));
        cx.notify();
    }
    fn complete_login(&mut self, id: u64, outcome: SuperGrokOutcome, cx: &mut Context<Self>) {
        if self.phase != Phase::Login(id) {
            return;
        }
        self.cancel = None;
        self.paste_tx = None;
        let choice = self.login_choice.take().unwrap_or(Choice::Grok);
        let (api_key, oauth) = match outcome {
            SuperGrokOutcome::Cancelled => {
                self.phase = Phase::Idle;
                self.notice = Some("Login cancelled. You can try again.".into());
                cx.notify();
                return;
            }
            SuperGrokOutcome::Failed(message) => {
                self.phase = Phase::Idle;
                self.error = Some(message);
                self.notice = None;
                cx.notify();
                return;
            }
            SuperGrokOutcome::ApiKey(key) => (Some(key), None),
            SuperGrokOutcome::OAuth(oauth) => (Some(oauth.access_token.clone()), Some(oauth)),
        };
        let (_, _, default_name, default_url) = choice.metadata();
        let (api_key, oauth) = if choice == Choice::OpenAi {
            if oauth.is_none() {
                self.phase = Phase::Idle;
                self.error =
                    Some("Sign in with OpenAI again to connect your ChatGPT subscription.".into());
                self.notice = None;
                cx.notify();
                return;
            }
            (None, oauth)
        } else {
            (api_key, oauth)
        };
        let target = self
            .editing
            .as_ref()
            .filter(|name| {
                self.providers.iter().any(|p| {
                    p.name == **name
                        && (p.api_url.trim_end_matches('/') == default_url
                            || (choice == Choice::OpenAi
                                && ri_sdk::config::is_openai_endpoint(&p.api_url)))
                })
            })
            .cloned()
            .unwrap_or_else(|| default_name.to_string());
        let message = if self.providers.iter().any(|p| p.name == target) {
            let credential = if let Some(oauth) = oauth.clone() {
                ProviderCredentialUpdate::SetOAuth { oauth }
            } else if let Some(api_key) = api_key.clone() {
                ProviderCredentialUpdate::SetApiKey { api_key }
            } else {
                ProviderCredentialUpdate::Keep
            };
            ClientMessage::update_provider(
                &target,
                None,
                Some(default_url.into()),
                credential,
                Some(ProviderCategory::Llm),
                None,
            )
        } else {
            ClientMessage::AddProvider {
                name: target.clone(),
                api_url: default_url.into(),
                api_key,
                category: ProviderCategory::Llm,
                config: None,
                oauth,
            }
        };
        (self.send)(message);
        self.refresh_after_save = true;
        self.phase = Phase::Saving(target);
        self.notice = Some(format!("Saving {default_name} connection…"));
        self.error = None;
        cx.notify();
    }
    fn handle(&mut self, action: Action, cx: &mut Context<Self>) {
        match action {
            Action::Choose(choice) => self.select(choice, cx),
            Action::Save => self.save(cx),
            Action::Edit(name) => self.edit(name, cx),
            Action::CancelEdit => self.cancel_edit(cx),
            Action::Login(method) => {
                let choice = match method {
                    LoginMethod::OpenAi => Some(Choice::OpenAi),
                    LoginMethod::Browser => Some(Choice::Grok),
                    LoginMethod::Import | LoginMethod::Paste => None,
                };
                if let Some(choice) = choice
                    && self.phase == Phase::Idle
                    && (self.editing.is_none() || self.choice != choice)
                {
                    self.select(choice, cx);
                }
                self.start_login(method, cx);
            }
            Action::CancelLogin => self.cancel_login(cx),
            Action::Clear if self.phase == Phase::Idle => {
                self.clear = !self.clear;
                cx.notify();
            }
            Action::Refresh(name) if self.phase == Phase::Idle => {
                self.refresh.insert(name.clone(), "Refreshing…");
                (self.send)(ClientMessage::RefreshModels {
                    provider_name: Some(name),
                });
                cx.notify();
            }
            Action::Remove(name) if self.phase == Phase::Idle => {
                self.deleting = Some(name);
                cx.notify();
            }
            Action::CancelRemove => {
                self.deleting = None;
                cx.notify();
            }
            Action::ConfirmRemove if self.phase == Phase::Idle => {
                if let Some(name) = self.deleting.take() {
                    (self.send)(ClientMessage::RemoveProvider { name });
                }
                cx.notify();
            }
            _ => {}
        }
    }
    fn button(
        &self,
        id: impl Into<String>,
        label: impl Into<String>,
        action: Action,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let id = id.into();
        let selected = matches!(action, Action::Choose(choice) if self.editing.is_none() && self.choice == choice);
        let enabled = self.phase == Phase::Idle
            || matches!(
                action,
                Action::CancelLogin | Action::Login(LoginMethod::Paste)
            ) && matches!(self.phase, Phase::Login(_));
        div()
            .id(id.clone())
            .debug_selector(move || id)
            .px_3()
            .py_2()
            .rounded_md()
            .border_1()
            .border_color(if selected {
                self.theme.brand
            } else {
                self.theme.border
            })
            .bg(if selected {
                self.theme.accent
            } else {
                self.theme.card
            })
            .text_color(if enabled {
                self.theme.foreground
            } else {
                self.theme.muted_foreground
            })
            .text_sm()
            .when(enabled, |el| {
                el.cursor_pointer()
                    .hover(|s| s.bg(self.theme.accent))
                    .on_click(cx.listener(move |panel, _, _, cx| panel.handle(action.clone(), cx)))
            })
            .child(label.into())
    }
}
impl Drop for ProviderPanel {
    fn drop(&mut self) {
        if let Some(cancel) = &self.cancel {
            cancel.store(true, Ordering::Release);
        }
    }
}
#[cfg(all(test, feature = "visual-capture"))]
mod tests;
