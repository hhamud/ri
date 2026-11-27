use super::*;
use gpui::{AppContext, Focusable, Modifiers, TestAppContext, VisualTestContext, px, size};
use ri_sdk::config::{ProviderCategory, ProviderCredentialKind};
use ri_sdk::protocol::{ErrorCode, ProviderCredentialUpdate};
use std::cell::RefCell;

fn summary(name: &str, category: ProviderCategory) -> ProviderSummary {
    ProviderSummary {
        name: name.into(),
        api_url: "https://example.test/v1".into(),
        category,
        config: None,
        credential_kind: ProviderCredentialKind::ApiKey,
        oauth_status: None,
        cached_model_count: 2,
    }
}
fn setup(
    cx: &mut TestAppContext,
) -> (
    Entity<ProviderPanel>,
    Rc<RefCell<Vec<ClientMessage>>>,
    &mut VisualTestContext,
) {
    cx.update(crate::components::bind_input_keys);
    let sent = Rc::new(RefCell::new(vec![]));
    let log = sent.clone();
    let (panel, cx) = cx.add_window_view(|_, cx| {
        ProviderPanel::new(
            cx,
            Rc::new(move |msg| log.borrow_mut().push(msg)),
            Rc::new(|_| {
                let (_, rx) = async_channel::unbounded();
                rx
            }),
        )
    });
    cx.simulate_resize(size(px(1000.), px(1200.)));
    cx.run_until_parked();
    (panel, sent, cx)
}
fn click(cx: &mut VisualTestContext, id: &'static str) {
    cx.run_until_parked();
    let bounds = cx
        .debug_bounds(id)
        .unwrap_or_else(|| panic!("missing rendered control {id}"));
    cx.simulate_mouse_move(bounds.center(), None, Modifiers::default());
    cx.simulate_click(bounds.center(), Modifiers::default());
    cx.run_until_parked();
}
fn type_into(panel: &Entity<ProviderPanel>, cx: &mut VisualTestContext, which: usize, text: &str) {
    let input = cx.read_entity(panel, |p, _| match which {
        0 => p.name.clone(),
        1 => p.url.clone(),
        _ => p.key.clone(),
    });
    cx.update(|window, cx| window.focus(&input.focus_handle(cx), cx));
    cx.simulate_keystrokes("cmd-a backspace");
    cx.simulate_input(text);
}

#[gpui::test]
fn p1_all_choices_have_guided_controls(cx: &mut TestAppContext) {
    let (panel, sent, cx) = setup(cx);
    assert!(
        cx.debug_bounds("setup-url").is_some(),
        "custom setup still has an API URL"
    );
    assert!(cx.debug_bounds("setup-name").is_some());
    assert!(cx.debug_bounds("setup-key").is_some());
    assert!(cx.debug_bounds("save-provider").is_some());
    assert!(cx.debug_bounds("guide-custom").is_some());
    for (label, guide) in [
        ("Sign in with OpenAI", "guide-openai"),
        ("Sign in with Grok", "guide-grok"),
    ] {
        click(cx, label);
        assert!(cx.debug_bounds("setup-url").is_none(), "{label}");
        assert!(cx.debug_bounds("setup-name").is_none(), "{label}");
        assert!(cx.debug_bounds("setup-key").is_none(), "{label}");
        assert!(cx.debug_bounds("save-provider").is_none(), "{label}");
        assert!(cx.debug_bounds("login-import").is_none());
        assert!(cx.debug_bounds("login-paste").is_none());
        assert!(cx.debug_bounds("setup-paste").is_none());
        assert!(cx.debug_bounds(guide).is_some(), "{guide}");
        assert!(sent.borrow().is_empty());
        cx.read_entity(&panel, |p, _| {
            assert!(matches!(p.phase, Phase::Login(_)), "{label}")
        });
        click(cx, "cancel-login");
        click(cx, "choice-custom");
        assert!(cx.debug_bounds("setup-url").is_some());
        assert!(cx.debug_bounds("save-provider").is_some());
        assert!(sent.borrow().is_empty());
    }
    assert!(cx.debug_bounds("provider-model").is_none());
}

#[gpui::test]
fn openai_manual_credentials_are_blocked_and_editing_offers_sign_in(cx: &mut TestAppContext) {
    let (panel, sent, cx) = setup(cx);
    type_into(&panel, cx, 0, "renamed-openai");
    type_into(&panel, cx, 1, "https://api.openai.com/v1");
    type_into(&panel, cx, 2, "sk-manual");
    click(cx, "save-provider");
    assert!(sent.borrow().is_empty());
    cx.read_entity(&panel, |p, _| {
        assert!(p.error.as_deref().unwrap().contains("Sign in with OpenAI"))
    });
    let mut legacy = summary("renamed-openai", ProviderCategory::Llm);
    legacy.api_url = "https://api.openai.com".into();
    legacy.credential_kind = ProviderCredentialKind::ApiKey;
    cx.update(|_, cx| {
        panel.update(cx, |p, cx| {
            p.receive(
                &ServerMessage::ProvidersList {
                    providers: vec![legacy],
                },
                cx,
            )
        })
    });
    click(cx, "edit-renamed-openai");
    assert!(cx.debug_bounds("setup-key").is_none());
    assert!(cx.debug_bounds("save-provider").is_none());
    assert!(cx.debug_bounds("Sign in with OpenAI").is_some());
}

#[gpui::test]
fn openai_sign_in_replaces_a_legacy_key_with_oauth(cx: &mut TestAppContext) {
    use ri_sdk::protocol::client::OAuthCredentialPayload;
    cx.update(crate::components::bind_input_keys);
    let sent = Rc::new(RefCell::new(Vec::new()));
    let log = sent.clone();
    let oauth = OAuthCredentialPayload {
        access_token: "chatgpt-access".into(),
        refresh_token: "chatgpt-refresh".into(),
        expires_at: 2000000000,
        token_endpoint: crate::platform::openai::TOKEN_URL.into(),
        client_id: crate::platform::openai::CLIENT_ID.into(),
        redirect_uri: crate::platform::openai::REDIRECT_URI.into(),
    };
    let (panel, cx) = cx.add_window_view(|_, cx| {
        ProviderPanel::new(
            cx,
            Rc::new(move |message| log.borrow_mut().push(message)),
            Rc::new(move |_| {
                let (tx, rx) = async_channel::unbounded();
                tx.try_send(SuperGrokOutcome::OAuth(oauth.clone())).unwrap();
                rx
            }),
        )
    });
    cx.simulate_resize(size(px(1000.), px(1200.)));
    let mut legacy = summary("renamed-openai", ProviderCategory::Llm);
    legacy.api_url = "https://api.openai.com".into();
    legacy.credential_kind = ProviderCredentialKind::ApiKey;
    cx.update(|_, cx| {
        panel.update(cx, |p, cx| {
            p.receive(
                &ServerMessage::ProvidersList {
                    providers: vec![legacy],
                },
                cx,
            )
        })
    });
    click(cx, "edit-renamed-openai");
    click(cx, "Sign in with OpenAI");
    cx.run_until_parked();
    let messages = sent.borrow();
    assert_eq!(messages.len(), 1);
    match &messages[0] {
        ClientMessage::UpdateProvider {
            name,
            credential: ProviderCredentialUpdate::SetOAuth { oauth },
            ..
        } => {
            assert_eq!(name, "renamed-openai");
            assert_eq!(oauth.access_token, "chatgpt-access");
            assert_eq!(oauth.refresh_token, "chatgpt-refresh");
        }
        _ => panic!(
            "expected subscription credential update, got {:?}",
            messages[0]
        ),
    }
}

#[gpui::test]
fn p2_valid_input_submits_one_normalized_command(cx: &mut TestAppContext) {
    use gpui::proptest::{prelude::*, test_runner::*};
    let strategy = (
        "[a-zA-Z0-9_-]{1,32}",
        "[a-z0-9]{1,20}",
        "[a-zA-Z0-9_-]{0,32}",
        any::<bool>(),
    );
    let mut runner = TestRunner::new(Config {
        cases: 32,
        rng_seed: RngSeed::Fixed(20261010),
        ..Config::default()
    });
    let context = RefCell::new(cx);
    runner
        .run(&strategy, |(name, host, key, secure)| {
            let mut context = context.borrow_mut();
            let (panel, sent, cx) = setup(&mut context);
            click(cx, "choice-custom");
            type_into(&panel, cx, 0, &format!("  {name}  "));
            let url = format!("{}://{host}.test/v1", if secure { "https" } else { "http" });
            type_into(&panel, cx, 1, &format!(" {url} "));
            type_into(&panel, cx, 2, &format!(" {key} "));
            click(cx, "save-provider");
            let messages = sent.borrow();
            assert_eq!(messages.len(), 1);
            match &messages[0] {
                ClientMessage::AddProvider {
                    name: actual,
                    api_url,
                    api_key,
                    category,
                    oauth,
                    ..
                } => {
                    assert_eq!(actual, &name);
                    assert_eq!(api_url, &url);
                    assert_eq!(api_key, &if key.is_empty() { None } else { Some(key) });
                    assert_eq!(*category, ProviderCategory::Llm);
                    assert!(oauth.is_none());
                }
                _ => panic!("expected provider create"),
            }
            cx.read_entity(&panel, |p, cx| {
                assert_eq!(p.phase, Phase::Saving(name.clone()));
                assert_eq!(p.name.read(cx).text().trim(), name);
                assert!(!p.notice.as_deref().unwrap_or("").contains("saved"));
            });
            Ok(())
        })
        .unwrap();
}

#[gpui::test]
fn p2_invalid_fields_do_not_submit_or_erase_draft(cx: &mut TestAppContext) {
    let (panel, sent, cx) = setup(cx);
    click(cx, "choice-custom");
    for (name, url) in [
        ("", "https://example.test/v1"),
        ("  ", "https://example.test/v1"),
        ("demo", ""),
        ("demo", "ftp://example.test"),
        ("demo", "invalid"),
        ("demo", "https://"),
    ] {
        type_into(&panel, cx, 0, name);
        type_into(&panel, cx, 1, url);
        click(cx, "save-provider");
        assert!(sent.borrow().is_empty());
        cx.read_entity(&panel, |p, cx| {
            assert!(p.error.is_some());
            assert_eq!(p.url.read(cx).text(), url);
        });
    }
}

#[gpui::test]
fn p3_credential_edit_truth_table_and_cancel(cx: &mut TestAppContext) {
    let (panel, sent, cx) = setup(cx);
    for category in [ProviderCategory::Llm, ProviderCategory::Misc] {
        for mode in 0..5 {
            cx.update(|_, cx| {
                panel.update(cx, |p, cx| {
                    p.receive(
                        &ServerMessage::ProvidersList {
                            providers: vec![summary("demo", category)],
                        },
                        cx,
                    );
                })
            });
            click(cx, "edit-demo");
            if mode == 1 || mode == 3 {
                type_into(&panel, cx, 2, " replacement ");
            }
            if mode == 2 || mode == 3 {
                click(cx, "clear-credential");
            }
            if mode == 4 {
                click(cx, "cancel-edit");
            } else {
                click(cx, "save-provider");
            }
            if mode == 3 || mode == 4 {
                assert!(sent.borrow().is_empty());
            } else {
                let messages = sent.borrow();
                assert_eq!(messages.len(), 1);
                match &messages[0] {
                    ClientMessage::UpdateProvider {
                        name,
                        credential,
                        category: actual,
                        ..
                    } => {
                        assert_eq!(name, "demo");
                        assert_eq!(*actual, Some(category));
                        match (mode, credential) {
                            (0, ProviderCredentialUpdate::Keep) => {}
                            (1, ProviderCredentialUpdate::SetApiKey { api_key }) => {
                                assert_eq!(api_key, "replacement");
                            }
                            (2, ProviderCredentialUpdate::Clear) => {}
                            _ => panic!("unexpected credential update: {credential:?}"),
                        }
                    }
                    _ => panic!("expected edit"),
                }
            }
            cx.update(|_, cx| {
                panel.update(cx, |p, cx| {
                    p.receive(
                        &ServerMessage::ProviderAdded {
                            name: "demo".into(),
                        },
                        cx,
                    );
                    p.cancel_edit(cx);
                })
            });
            sent.borrow_mut().clear();
        }
    }
}

#[gpui::test]
fn p4_login_reference_sequences(cx: &mut TestAppContext) {
    use gpui::proptest::test_runner::*;
    let strategy = gpui::proptest::collection::vec(0u8..6, 1..25);
    let mut runner = TestRunner::new(Config {
        cases: 64,
        rng_seed: RngSeed::Fixed(20261010),
        ..Config::default()
    });
    let context = RefCell::new(cx);
    runner
        .run(&strategy, |actions| {
            let mut context = context.borrow_mut();
            let (panel, sent, cx) = setup(&mut context);
            // Independent model: only Idle starts; only current Login completion saves;
            // cancellation invalidates; only matching acknowledgement ends Saving.
            let mut model = Phase::Idle;
            let mut id = 0u64;
            let mut saves = 0usize;
            let mut refreshes = 0usize;
            let prefix = [0, 1, 2, 0, 2, 4, 3, 0, 5, 0, 2, 3];
            for action in prefix.into_iter().chain(actions) {
                cx.update(|_, cx| {
                    panel.update(cx, |p, cx| match action {
                        0 => p.start_login(LoginMethod::Browser, cx),
                        1 => p.cancel_login(cx),
                        2 => p.complete_login(
                            id,
                            SuperGrokOutcome::ApiKey("synthetic-key".into()),
                            cx,
                        ),
                        3 => p.receive(
                            &ServerMessage::ProviderAdded {
                                name: "supergrok".into(),
                            },
                            cx,
                        ),
                        4 => p.receive(
                            &ServerMessage::ProviderAdded {
                                name: "other".into(),
                            },
                            cx,
                        ),
                        _ => p.complete_login(
                            id,
                            SuperGrokOutcome::Failed("synthetic failure".into()),
                            cx,
                        ),
                    })
                });
                match action {
                    0 if model == Phase::Idle => {
                        id += 1;
                        model = Phase::Login(id);
                    }
                    1 if matches!(model, Phase::Login(_)) => model = Phase::Idle,
                    2 if model == Phase::Login(id) => {
                        saves += 1;
                        model = Phase::Saving("supergrok".into());
                    }
                    3 if model == Phase::Saving("supergrok".into()) => {
                        model = Phase::Idle;
                        refreshes += 1;
                    }
                    5 if model == Phase::Login(id) => model = Phase::Idle,
                    _ => {}
                }
                cx.read_entity(&panel, |p, _| assert_eq!(p.phase, model));
                assert_eq!(sent.borrow().len(), saves + refreshes);
            }
            Ok(())
        })
        .unwrap();
}

#[gpui::test]
fn p4_ui_cancel_stale_completion_server_failure_and_retry(cx: &mut TestAppContext) {
    let (panel, sent, cx) = setup(cx);
    click(cx, "Sign in with Grok");
    click(cx, "cancel-login");
    click(cx, "Sign in with Grok");
    cx.update(|_, cx| {
        panel.update(cx, |p, cx| {
            p.complete_login(1, SuperGrokOutcome::ApiKey("stale".into()), cx)
        })
    });
    assert!(sent.borrow().is_empty());
    cx.update(|_, cx| {
        panel.update(cx, |p, cx| {
            p.complete_login(2, SuperGrokOutcome::ApiKey("new".into()), cx)
        })
    });
    assert_eq!(sent.borrow().len(), 1);
    cx.read_entity(&panel, |p, _| {
        assert_eq!(p.phase, Phase::Saving("supergrok".into()))
    });
    cx.update(|_, cx| {
        panel.update(cx, |p, cx| {
            p.receive(
                &ServerMessage::error(ErrorCode::ProviderError, "Save failed"),
                cx,
            )
        })
    });
    cx.read_entity(&panel, |p, _| {
        assert_eq!(p.phase, Phase::Idle);
        assert!(p.error.is_some());
    });
    click(cx, "Sign in with Grok");
    cx.read_entity(&panel, |p, _| assert_eq!(p.phase, Phase::Login(3)));
}

#[gpui::test]
fn p5_list_refresh_filter_delete_and_catalog(cx: &mut TestAppContext) {
    let (panel, sent, cx) = setup(cx);
    for count in 0..=8 {
        let providers = (0..count)
            .map(|i| {
                let p = summary(&format!("row-{i}"), ProviderCategory::Llm);
                p
            })
            .collect();
        cx.update(|_, cx| {
            panel.update(cx, |p, cx| {
                p.receive(&ServerMessage::ProvidersList { providers }, cx)
            })
        });
        assert!(sent.borrow().is_empty());
    }
    cx.update(|_, cx| {
        panel.update(cx, |p, cx| {
            p.receive(
                &ServerMessage::ProvidersList {
                    providers: vec![summary("demo", ProviderCategory::Llm)],
                },
                cx,
            )
        })
    });
    click(cx, "refresh-demo");
    assert!(
        matches!(&sent.borrow()[0], ClientMessage::RefreshModels { provider_name: Some(name) } if name == "demo")
    );
    sent.borrow_mut().clear();
    click(cx, "remove-demo");
    click(cx, "cancel-remove");
    assert!(sent.borrow().is_empty());
    click(cx, "remove-demo");
    click(cx, "confirm-remove");
    assert!(matches!(&sent.borrow()[0], ClientMessage::RemoveProvider { name } if name == "demo"));
}

#[gpui::test]
fn p4_idle_result_never_saves(cx: &mut TestAppContext) {
    let (panel, sent, cx) = setup(cx);
    cx.update(|_, cx| {
        panel.update(cx, |p, cx| {
            p.complete_login(55, SuperGrokOutcome::ApiKey("stale".into()), cx)
        })
    });
    assert!(
        sent.borrow().is_empty(),
        "an idle or cancelled login must not save"
    );
}

#[gpui::test]
fn p5_filter_and_status_partitions(cx: &mut TestAppContext) {
    use ri_sdk::config::OAuthStatus;
    let (panel, sent, cx) = setup(cx);
    let mut row = summary("demo", ProviderCategory::Llm);
    for (kind, oauth, expected) in [
        (ProviderCredentialKind::None, None, "No saved credential"),
        (ProviderCredentialKind::ApiKey, None, "API key saved"),
        (
            ProviderCredentialKind::OAuth,
            Some(OAuthStatus::Valid),
            "Signed in",
        ),
        (
            ProviderCredentialKind::OAuth,
            Some(OAuthStatus::Expiring),
            "Session expiring",
        ),
        (
            ProviderCredentialKind::OAuth,
            Some(OAuthStatus::Expired),
            "Sign in again",
        ),
        (
            ProviderCredentialKind::OAuth,
            Some(OAuthStatus::ReauthRequired),
            "Sign in again",
        ),
    ] {
        row.credential_kind = kind;
        row.oauth_status = oauth;
        cx.update(|_, cx| {
            panel.update(cx, |p, cx| {
                p.receive(
                    &ServerMessage::ProvidersList {
                        providers: vec![row.clone()],
                    },
                    cx,
                )
            })
        });
        assert_eq!(
            cx.read_entity(&panel, |p, _| p.status(&row)),
            format!("{expected} · 2 models")
        );
    }
    cx.update(|_, cx| {
        panel.update(cx, |p, cx| {
            p.receive(
                &ServerMessage::ProviderModelsRefreshed {
                    provider_name: "demo".into(),
                    models: vec![],
                },
                cx,
            )
        })
    });
    cx.read_entity(&panel, |p, _| {
        assert_eq!(p.providers[0].cached_model_count, 0)
    });
    let input = cx.read_entity(&panel, |p, _| p.search.clone());
    cx.update(|window, cx| window.focus(&input.focus_handle(cx), cx));
    cx.simulate_input("NO MATCH");
    cx.run_until_parked();
    assert!(cx.debug_bounds("edit-demo").is_none());
    cx.simulate_keystrokes("cmd-a");
    cx.simulate_input("EXAMPLE.TEST");
    cx.run_until_parked();
    assert!(cx.debug_bounds("edit-demo").is_some());
    assert!(sent.borrow().is_empty());
}

#[gpui::test]
fn p4_external_oauth_delivery_waits_for_ack_and_preserves_payload(cx: &mut TestAppContext) {
    use ri_sdk::protocol::client::OAuthCredentialPayload;
    cx.update(crate::components::bind_input_keys);
    let sent = Rc::new(RefCell::new(Vec::new()));
    let requests = Rc::new(RefCell::new(Vec::<(
        LoginRequest,
        async_channel::Sender<SuperGrokOutcome>,
    )>::new()));
    let (panel, cx) = cx.add_window_view(|_, cx| {
        ProviderPanel::new(
            cx,
            {
                let sent = sent.clone();
                Rc::new(move |m| sent.borrow_mut().push(m))
            },
            {
                let requests = requests.clone();
                Rc::new(move |request| {
                    let (tx, rx) = async_channel::unbounded();
                    requests.borrow_mut().push((request, tx));
                    rx
                })
            },
        )
    });
    cx.simulate_resize(size(px(1000.), px(1200.)));
    for (selector, method) in [
        ("Sign in with Grok", LoginMethod::Browser),
        ("Sign in with OpenAI", LoginMethod::OpenAi),
    ] {
        click(cx, selector);
        let (request, tx) = requests
            .borrow_mut()
            .pop()
            .expect("external login effect reached");
        assert_eq!(request.method, method);
        let mut oauth = OAuthCredentialPayload {
            access_token: "synthetic-access".into(),
            refresh_token: "synthetic-refresh".into(),
            expires_at: 2000000000,
            token_endpoint: "https://auth.x.ai/oauth2/token".into(),
            client_id: "synthetic-client".into(),
            redirect_uri: "http://127.0.0.1:56121/callback".into(),
        };
        let expected_name;
        let expected_url;
        if method == LoginMethod::OpenAi {
            expected_name = "openai";
            expected_url = "https://api.openai.com/v1";
            oauth.token_endpoint = crate::platform::openai::TOKEN_URL.into();
            oauth.client_id = crate::platform::openai::CLIENT_ID.into();
            oauth.redirect_uri = crate::platform::openai::REDIRECT_URI.into();
            tx.try_send(SuperGrokOutcome::OAuth(oauth.clone())).unwrap();
        } else {
            expected_name = "supergrok";
            expected_url = "https://api.x.ai/v1";
            tx.try_send(SuperGrokOutcome::OAuth(oauth.clone())).unwrap();
        }
        cx.run_until_parked();
        assert_eq!(sent.borrow().len(), 1);
        let messages = sent.borrow();
        match &messages[0] {
            ClientMessage::AddProvider {
                name,
                api_url,
                api_key,
                oauth: actual,
                ..
            } => {
                assert_eq!(name, expected_name);
                assert_eq!(api_url, expected_url);
                if method == LoginMethod::OpenAi {
                    assert!(api_key.is_none());
                    let actual = actual.as_ref().expect("ChatGPT OAuth credentials");
                    assert_eq!(actual.access_token, oauth.access_token);
                    assert_eq!(actual.refresh_token, oauth.refresh_token);
                    assert_eq!(actual.token_endpoint, crate::platform::openai::TOKEN_URL);
                } else {
                    let oauth = actual.as_ref().expect("grok oauth");
                    assert_eq!(api_key.as_deref(), Some(oauth.access_token.as_str()));
                    assert_eq!(oauth.access_token, "synthetic-access");
                    assert_eq!(oauth.refresh_token, "synthetic-refresh");
                }
            }
            _ => panic!("expected credential save"),
        }
        drop(messages);
        cx.read_entity(&panel, |p, _| {
            assert_eq!(p.phase, Phase::Saving(expected_name.into()));
            assert!(!p.notice.as_deref().unwrap().contains("saved"));
        });
        cx.update(|_, cx| {
            panel.update(cx, |p, cx| {
                p.receive(
                    &ServerMessage::ProviderAdded {
                        name: expected_name.into(),
                    },
                    cx,
                );
                p.receive(
                    &ServerMessage::ProvidersList {
                        providers: vec![summary("supergrok", ProviderCategory::Llm)],
                    },
                    cx,
                );
            })
        });
        cx.read_entity(&panel, |p, _| {
            assert_eq!(p.phase, Phase::Idle);
            assert!(p.notice.as_deref().unwrap().contains("saved"));
        });
        sent.borrow_mut().clear();
    }
    click(cx, "Sign in with Grok");
    let (request, tx) = requests.borrow_mut().pop().unwrap();
    click(cx, "cancel-login");
    assert!(request.cancel.load(std::sync::atomic::Ordering::Acquire));
    tx.try_send(SuperGrokOutcome::ApiKey("cancelled-result".into()))
        .unwrap();
    cx.run_until_parked();
    assert!(sent.borrow().is_empty());
}

#[gpui::test]
fn p2_server_failure_preserves_draft_and_retry_submits(cx: &mut TestAppContext) {
    let (panel, sent, cx) = setup(cx);
    click(cx, "choice-custom");
    type_into(&panel, cx, 0, "demo");
    type_into(&panel, cx, 1, "https://example.test/v1");
    type_into(&panel, cx, 2, "synthetic-key");
    click(cx, "save-provider");
    cx.update(|_, cx| {
        panel.update(cx, |p, cx| {
            p.receive(
                &ServerMessage::error(ErrorCode::ProviderError, "Save rejected"),
                cx,
            )
        })
    });
    cx.read_entity(&panel, |p, cx| {
        assert_eq!(p.phase, Phase::Idle);
        assert_eq!(p.name.read(cx).text(), "demo");
        assert_eq!(p.url.read(cx).text(), "https://example.test/v1");
        assert_eq!(p.key.read(cx).text(), "synthetic-key");
    });
    assert!(cx.debug_bounds("provider-error").is_some());
    click(cx, "save-provider");
    assert_eq!(sent.borrow().len(), 2);
}

#[gpui::test]
fn p5_refresh_error_and_remove_acknowledgement(cx: &mut TestAppContext) {
    let (panel, sent, cx) = setup(cx);
    cx.update(|_, cx| {
        panel.update(cx, |p, cx| {
            p.receive(
                &ServerMessage::ProvidersList {
                    providers: vec![summary("demo", ProviderCategory::Llm)],
                },
                cx,
            )
        })
    });
    click(cx, "refresh-demo");
    cx.read_entity(&panel, |p, _| {
        assert_eq!(p.refresh.get("demo"), Some(&"Refreshing…"))
    });
    cx.update(|_, cx| {
        panel.update(cx, |p, cx| {
            p.receive(
                &ServerMessage::error(
                    ErrorCode::ProviderError,
                    "Catalog failed; cached models kept",
                ),
                cx,
            )
        })
    });
    cx.read_entity(&panel, |p, _| {
        assert_eq!(p.refresh.get("demo"), Some(&"Refresh failed"));
        assert_eq!(p.providers[0].cached_model_count, 2);
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("provider-error").is_some());
    click(cx, "remove-demo");
    click(cx, "confirm-remove");
    assert_eq!(sent.borrow().len(), 2);
    cx.update(|_, cx| {
        panel.update(cx, |p, cx| {
            p.receive(
                &ServerMessage::ProviderRemoved {
                    name: "demo".into(),
                },
                cx,
            )
        })
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("edit-demo").is_none());
}
