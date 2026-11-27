//! The model menu: a filter over model ids and provider names, arrows that move
//! a highlight Enter can pick, Escape that lets go, and a footer that lands on
//! the section where providers are configured.

use gpui::{AppContext, Entity, Modifiers, TestAppContext, VisualTestContext, px, size};
use ri_sdk::config::{ProviderCategory, ProviderCredentialKind, ProviderSummary};
use ri_sdk::protocol::{ModelSummaryData, ServerMessage};

use super::super::{RiApp, bind_app_keys};
use crate::platform::config::BootstrapConfig;
use crate::transport::{TransportEvent, TransportHandle};
use crate::views::chat::filtered_models;

struct Desktop {
    app: Entity<RiApp>,
    inject: async_channel::Sender<TransportEvent>,
}

fn boot(cx: &mut TestAppContext) -> (Desktop, &mut VisualTestContext) {
    cx.update(bind_app_keys);
    let (transport, inject) = TransportHandle::scripted();
    let (app, cx) =
        cx.add_window_view(|_, cx| RiApp::new_offline(cx, transport, BootstrapConfig::default()));
    cx.simulate_resize(size(px(1440.), px(900.)));
    cx.run_until_parked();
    (Desktop { app, inject }, cx)
}

fn push(desktop: &Desktop, cx: &mut VisualTestContext, message: ServerMessage) {
    desktop
        .inject
        .try_send(TransportEvent::message(message))
        .unwrap();
    cx.run_until_parked();
}

fn provider(name: &str) -> ProviderSummary {
    ProviderSummary {
        name: name.into(),
        api_url: "https://example.test/v1".into(),
        category: ProviderCategory::Llm,
        config: None,
        credential_kind: ProviderCredentialKind::ApiKey,
        oauth_status: None,
        cached_model_count: 0,
    }
}

fn model(id: &str, provider: &str) -> ModelSummaryData {
    ModelSummaryData {
        id: id.into(),
        provider: provider.into(),
        owned_by: None,
        context_window: Some(128_000),
        max_tokens: None,
        capabilities: None,
    }
}

/// Two providers and eight models: enough for the menu to grow a filter.
fn catalog(desktop: &Desktop, cx: &mut VisualTestContext) {
    push(
        desktop,
        cx,
        ServerMessage::ProvidersList {
            providers: vec![provider("openai"), provider("anthropic"), provider("local")],
        },
    );
    push(
        desktop,
        cx,
        ServerMessage::models_list(
            vec![
                model("openai/gpt-5", "openai"),
                model("openai/gpt-5-mini", "openai"),
                model("openai/o3", "openai"),
                model("anthropic/claude-sonnet", "anthropic"),
                model("anthropic/claude-haiku", "anthropic"),
                model("anthropic/claude-opus", "anthropic"),
                model("local/qwen-coder", "local"),
                model("local/qwen-chat", "local"),
            ],
            "openai/gpt-5",
        ),
    );
}

/// The chip opens the menu with the field focused, so a filter starts with
/// typing.
#[gpui::test]
fn the_filter_is_focused_when_the_menu_opens(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    catalog(&desktop, cx);
    open_menu(&desktop, cx);
    cx.simulate_input("claude");
    cx.run_until_parked();
    assert_eq!(
        cx.read_entity(&desktop.app, |app, _| app.state.model_query.clone()),
        "claude"
    );
    let rows = cx.read_entity(&desktop.app, |app, _| filtered_models(&app.state).len());
    assert_eq!(rows, 3, "only the three anthropic models survive");
    assert!(
        cx.debug_bounds("model-row-anthropic/claude-sonnet")
            .is_some(),
        "and the rows it kept are the ones drawn"
    );
    assert!(
        cx.debug_bounds("model-row-openai/gpt-5").is_none(),
        "a filtered-out model is not painted"
    );
}

/// The filter reads provider names as well as model ids.
#[gpui::test]
fn the_filter_matches_a_provider_name(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    catalog(&desktop, cx);
    open_menu(&desktop, cx);
    cx.simulate_input("local");
    cx.run_until_parked();
    let rows = cx.read_entity(&desktop.app, |app, _| {
        filtered_models(&app.state)
            .into_iter()
            .map(|row| row.id)
            .collect::<Vec<_>>()
    });
    assert_eq!(rows, vec!["local/qwen-coder", "local/qwen-chat"]);
}

/// A filter that matches nothing says so and offers the way back.
#[gpui::test]
fn a_filter_that_matches_nothing_offers_the_clear(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    catalog(&desktop, cx);
    open_menu(&desktop, cx);
    cx.simulate_input("zzzz");
    cx.run_until_parked();
    let empty = cx
        .debug_bounds("model-no-match")
        .expect("the menu says nothing matched");
    assert!(empty.size.height > px(0.));
    let clear = cx
        .debug_bounds("model-clear-filter")
        .expect("and offers Clear");
    cx.simulate_click(clear.center(), Modifiers::default());
    cx.run_until_parked();
    assert_eq!(
        cx.read_entity(&desktop.app, |app, _| app.state.model_query.clone()),
        ""
    );
}

/// ↓ moves the highlight and Enter picks it, closing the menu on the model the
/// reader chose rather than on the row under the mouse.
#[gpui::test]
fn arrows_move_the_highlight_and_enter_picks_it(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    // A session is what holds the active model, so one has to exist before the
    // menu can change it.
    push(
        &desktop,
        cx,
        ServerMessage::authenticated_with_thinking(
            "s1",
            "fixture-model",
            "high",
            Some("general".into()),
            true,
        ),
    );
    catalog(&desktop, cx);
    open_menu(&desktop, cx);
    // The menu opens on the model in use, so one press of ↓ is the next row.
    cx.simulate_keystrokes("down");
    cx.run_until_parked();
    assert_eq!(
        cx.read_entity(&desktop.app, |app, _| app.state.model_highlight),
        1
    );
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let (model, open) = cx.read_entity(&desktop.app, |app, _| {
        (
            app.state
                .current_session()
                .map(|session| session.active_model.clone()),
            app.state.model_menu_open,
        )
    });
    assert_eq!(model.as_deref(), Some("openai/gpt-5-mini"));
    assert!(!open, "picking a model closes the menu");
}

/// Escape is the way out, and it takes the filter with it.
#[gpui::test]
fn escape_closes_the_menu_and_drops_the_filter(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    catalog(&desktop, cx);
    open_menu(&desktop, cx);
    cx.simulate_input("qwen");
    cx.run_until_parked();
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    let (open, query) = cx.read_entity(&desktop.app, |app, _| {
        (app.state.model_menu_open, app.state.model_query.clone())
    });
    assert!(!open, "Escape closes the menu");
    assert_eq!(query, "", "and the next opening starts from every model");
}

/// The footer row is the way to add what the list cannot show.
#[gpui::test]
fn manage_providers_lands_on_the_providers_section(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    catalog(&desktop, cx);
    open_menu(&desktop, cx);
    let manage = cx
        .debug_bounds("model-manage-providers")
        .expect("the menu names where providers are configured");
    cx.simulate_click(manage.center(), Modifiers::default());
    cx.run_until_parked();
    let (page, section) = cx.read_entity(&desktop.app, |app, _| {
        (app.state.page, app.state.settings_section)
    });
    assert_eq!(page, crate::state::AppPage::Settings);
    assert_eq!(section, crate::state::SettingsSection::Providers);
}

/// What the chip does: the same call the handler makes.
fn open_menu(desktop: &Desktop, cx: &mut VisualTestContext) {
    cx.update(|window, cx| {
        desktop
            .app
            .update(cx, |app, cx| app.open_model_menu(window, cx));
    });
    cx.run_until_parked();
}
