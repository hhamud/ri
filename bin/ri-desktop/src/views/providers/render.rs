use super::*;

fn field(theme: Theme, label: &'static str, input: Entity<TextInput>) -> impl IntoElement {
    div()
        .w_full()
        .min_w_0()
        .flex()
        .flex_col()
        .gap_1()
        .child(
            div()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(label),
        )
        .child(input)
}
impl Render for ProviderPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let mut setup = div().w_full().min_w_0().flex().flex_col().gap_3().child(
            div()
                .text_lg()
                .font_weight(FontWeight::SEMIBOLD)
                .child(if self.editing.is_some() {
                    "Edit connection"
                } else {
                    "Connect an AI provider"
                }),
        );
        let manual = self.choice == Choice::Custom;
        if self.editing.is_none() {
            setup = setup.child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(self.button(
                        "Sign in with OpenAI",
                        "Sign in with OpenAI",
                        Action::Login(LoginMethod::OpenAi),
                        cx,
                    ))
                    .child(self.button(
                        "Sign in with Grok",
                        "Sign in with Grok",
                        Action::Login(LoginMethod::Browser),
                        cx,
                    ))
                    .child(self.button(
                        "choice-custom",
                        "Custom",
                        Action::Choose(Choice::Custom),
                        cx,
                    )),
            );
        } else if !manual {
            let (id, method) = if self.choice == Choice::OpenAi {
                ("Sign in with OpenAI", LoginMethod::OpenAi)
            } else {
                ("Sign in with Grok", LoginMethod::Browser)
            };
            setup = setup.child(self.button(id, id, Action::Login(method), cx));
        }
        let (guide, text) = if self.editing.is_some() && manual {
            (
                "guide-edit",
                "Leave the API key blank to keep the saved credential. Models are discovered automatically.",
            )
        } else {
            match self.choice {
                Choice::OpenAi => (
                    "guide-openai",
                    "Sign in with OpenAI to use your ChatGPT subscription.",
                ),
                Choice::Grok => (
                    "guide-grok",
                    "Sign in with Grok in your browser. RI saves the connection when the browser comes back.",
                ),
                Choice::Custom => (
                    "guide-custom",
                    "Connect any OpenAI-compatible API. Enter its base URL and an API key if it needs one. Models are discovered automatically.",
                ),
            }
        };
        setup = setup.child(
            div()
                .w_full()
                .min_w_0()
                .debug_selector(move || guide.into())
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(text),
        );
        if manual {
            setup = setup
                .child(
                    div()
                        .flex()
                        .gap_3()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .debug_selector(|| "setup-name".into())
                                .child(field(theme, "Connection name", self.name.clone())),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .debug_selector(|| "setup-url".into())
                                .child(field(theme, "API URL", self.url.clone())),
                        ),
                )
                .child(div().debug_selector(|| "setup-key".into()).child(field(
                    theme,
                    if self.editing.is_some() {
                        "API key (blank keeps saved)"
                    } else {
                        "API key (optional)"
                    },
                    self.key.clone(),
                )));
            if self.editing.is_some() {
                setup = setup.child(self.button(
                    "clear-credential",
                    if self.clear {
                        "✓ Clear saved credential on save"
                    } else {
                        "Clear saved credential on save"
                    },
                    Action::Clear,
                    cx,
                ));
            }
            let mut controls = div().flex().gap_2().child(self.button(
                "save-provider",
                if matches!(self.phase, Phase::Saving(_)) {
                    "Saving…"
                } else if self.editing.is_some() {
                    "Save changes"
                } else {
                    "Save connection"
                },
                Action::Save,
                cx,
            ));
            if self.editing.is_some() {
                controls = controls.child(self.button(
                    "cancel-edit",
                    "Cancel edit",
                    Action::CancelEdit,
                    cx,
                ));
            }
            setup = setup.child(controls);
        }
        if matches!(self.phase, Phase::Login(_)) {
            setup =
                setup.child(self.button("cancel-login", "Cancel login", Action::CancelLogin, cx));
        }
        if let Some(notice) = &self.notice {
            setup = setup.child(
                div()
                    .debug_selector(|| "provider-notice".into())
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child(notice.clone()),
            );
        }
        if let Some(error) = &self.error {
            setup = setup.child(
                div()
                    .debug_selector(|| "provider-error".into())
                    .text_sm()
                    .text_color(theme.destructive)
                    .child(error.clone()),
            );
        }
        let query = self.search.read(cx).text().trim().to_lowercase();
        let mut saved = div()
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .text_lg()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Your connections"),
            )
            .child(self.search.clone());
        let mut count = 0;
        for provider in self.providers.clone() {
            if !format!("{} {}", provider.name, provider.api_url)
                .to_lowercase()
                .contains(&query)
            {
                continue;
            }
            count += 1;
            let name = provider.name.clone();
            let mut row = div()
                .flex()
                .flex_col()
                .gap_2()
                .py_3()
                .border_b_1()
                .border_color(theme.border)
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::MEDIUM)
                        .child(name.clone()),
                )
                .child(
                    div()
                        .text_sm()
                        .text_color(theme.muted_foreground)
                        .child(provider.api_url.clone()),
                )
                .child(
                    div()
                        .text_sm()
                        .text_color(theme.muted_foreground)
                        .child(self.status(&provider)),
                );
            if let Some(status) = self.refresh.get(&name) {
                row = row.child(
                    div()
                        .text_sm()
                        .text_color(theme.muted_foreground)
                        .child(*status),
                );
            }
            let mut actions = div().flex().gap_2().child(self.button(
                format!("edit-{name}"),
                "Edit",
                Action::Edit(name.clone()),
                cx,
            ));
            if provider.category == ProviderCategory::Llm {
                actions = actions.child(self.button(
                    format!("refresh-{name}"),
                    "Refresh models",
                    Action::Refresh(name.clone()),
                    cx,
                ));
            }
            row = row.child(actions.child(self.button(
                format!("remove-{name}"),
                "Remove",
                Action::Remove(name),
                cx,
            )));
            saved = saved.child(row);
        }
        if count == 0 {
            saved = saved.child(div().text_sm().text_color(theme.muted_foreground).child(
                if query.is_empty() {
                    "Connect a provider above to get started."
                } else {
                    "No connections match your search."
                },
            ));
        }
        if let Some(name) = &self.deleting {
            saved = saved.child(
                div()
                    .p_3()
                    .border_1()
                    .border_color(theme.destructive)
                    .rounded_md()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(format!(
                        "Remove {name}? Its saved credential will be removed."
                    ))
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(self.button("cancel-remove", "Cancel", Action::CancelRemove, cx))
                            .child(self.button(
                                "confirm-remove",
                                "Remove connection",
                                Action::ConfirmRemove,
                                cx,
                            )),
                    ),
            );
        }
        div()
            .id("provider-panel")
            .debug_selector(|| "provider-panel".into())
            .w_full()
            .min_w_0()
            .font_family(FONT_SANS)
            .text_color(theme.foreground)
            .flex()
            .flex_col()
            .gap_6()
            .child(setup)
            .child(saved)
    }
}
