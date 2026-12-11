use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext, px, size};
use ri_sdk::config::{ProviderCategory, ProviderCredentialKind, ProviderSummary};

use super::super::{RiApp, bind_app_keys};
use crate::platform::config::BootstrapConfig;
use crate::state::{AppPage, ChatAction, SettingsSection};
use crate::transport::TransportHandle;

struct Desktop {
    app: Entity<RiApp>,
}

fn boot(cx: &mut TestAppContext) -> (Desktop, &mut VisualTestContext) {
    cx.update(bind_app_keys);
    let (transport, _inject) = TransportHandle::scripted();
    let transport_for_app = transport.clone();
    let (app, cx) = cx.add_window_view(|_, cx| {
        RiApp::new_offline(cx, transport_for_app, BootstrapConfig::default())
    });
    cx.simulate_resize(size(px(1440.), px(900.)));
    cx.run_until_parked();
    (Desktop { app }, cx)
}

fn go_settings(cx: &mut VisualTestContext, desktop: &Desktop) {
    cx.update(|_, cx| {
        desktop.app.update(cx, |app, cx| {
            app.dispatch(
                ChatAction::SetPage {
                    page: AppPage::Settings,
                },
                cx,
            )
        });
    });
    cx.run_until_parked();
}

fn open(cx: &mut VisualTestContext, desktop: &Desktop, section: SettingsSection) {
    cx.update(|_, cx| {
        desktop.app.update(cx, |app, cx| {
            app.dispatch(ChatAction::SetSettingsSection { section }, cx)
        });
    });
    cx.run_until_parked();
}

fn mounted(cx: &mut VisualTestContext, id: &'static str) -> bool {
    cx.debug_bounds(id).is_some()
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

fn pane(cx: &mut VisualTestContext, section: SettingsSection) -> bool {
    cx.debug_bounds(section.selector()).is_some()
}

fn active_section(cx: &mut VisualTestContext, desktop: &Desktop) -> SettingsSection {
    cx.update(|_, cx| desktop.app.read(cx).state.settings_section)
}

#[gpui::test]
fn settings_opens_on_the_accounts_section(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    go_settings(cx, &desktop);

    assert_eq!(active_section(cx, &desktop), SettingsSection::Accounts);
    assert!(pane(cx, SettingsSection::Accounts));
    assert!(mounted(cx, "settings-body"));
    assert!(
        mounted(cx, "provider-panel"),
        "the account rows and the connect form share one section"
    );
}

#[gpui::test]
fn every_section_renders_exactly_one_pane(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    go_settings(cx, &desktop);

    for section in SettingsSection::ALL {
        open(cx, &desktop, section);
        assert_eq!(active_section(cx, &desktop), section);
        assert!(
            mounted(cx, "settings-body"),
            "{} has a scrolling body",
            section.as_str()
        );
        for other in SettingsSection::ALL {
            assert_eq!(
                pane(cx, other),
                other == section,
                "{} while showing {}",
                other.selector(),
                section.as_str()
            );
        }
    }
}

#[gpui::test]
fn a_section_with_nothing_to_save_shows_no_footer(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    go_settings(cx, &desktop);

    for section in [
        SettingsSection::Accounts,
        SettingsSection::Costs,
        SettingsSection::Notifications,
        SettingsSection::Audit,
    ] {
        open(cx, &desktop, section);
        assert!(
            !mounted(cx, "settings-footer"),
            "{} has no draft to save",
            section.as_str()
        );
        assert!(
            !mounted(cx, "settings-saved"),
            "{} never inherits another section's save",
            section.as_str()
        );
    }
}

#[gpui::test]
fn switching_sections_drops_the_saved_badge(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    go_settings(cx, &desktop);
    click(cx, "nav-machine");

    cx.update(|_, cx| {
        desktop.app.update(cx, |app, cx| {
            app.cage_net_allowlist_input
                .update(cx, |input, cx| input.set_text("10.0.0.0/8".to_string(), cx));
        });
    });
    cx.run_until_parked();
    assert!(mounted(cx, "settings-footer"));

    cx.simulate_keystrokes("cmd-s");
    cx.run_until_parked();
    assert!(
        mounted(cx, "settings-saved"),
        "the footer confirms the save on the section that saved"
    );

    click(cx, "nav-costs");
    assert!(
        !mounted(cx, "settings-saved"),
        "the badge belongs to the section that saved"
    );
    assert!(!mounted(cx, "settings-footer"));
}

#[gpui::test]
fn the_costs_section_links_out_and_invents_no_figure(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    go_settings(cx, &desktop);
    open(cx, &desktop, SettingsSection::Costs);

    assert!(mounted(cx, "settings-open-usage"));
    assert!(mounted(cx, "settings-open-limits"));
    assert!(
        cx.update(|_, cx| desktop.app.read(cx).state.usage.is_none()),
        "an offline app has no usage snapshot to draw"
    );
}

#[gpui::test]
fn the_nav_rail_and_pane_stay_inside_a_narrow_window(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    go_settings(cx, &desktop);
    for width in [720.0_f32, 900.0, 1440.0] {
        cx.simulate_resize(size(px(width), px(900.)));
        cx.run_until_parked();
        let rail = cx
            .debug_bounds("nav-accounts")
            .unwrap_or_else(|| panic!("missing nav at width {width}"));
        let body = cx
            .debug_bounds("settings-body")
            .unwrap_or_else(|| panic!("missing body at width {width}"));
        assert!(
            rail.origin.x >= px(0.) && rail.origin.x + rail.size.width <= px(width),
            "nav at width {width} spans {}..{}",
            rail.origin.x,
            rail.origin.x + rail.size.width
        );
        assert!(
            body.origin.x >= rail.origin.x + rail.size.width,
            "the pane starts after the rail at width {width}"
        );
        assert!(
            body.origin.x + body.size.width <= px(width),
            "the pane stays inside the window at width {width}"
        );
    }
}

fn provider(name: &str) -> ProviderSummary {
    ProviderSummary {
        name: name.to_string(),
        api_url: "http://127.0.0.1:11434".to_string(),
        category: ProviderCategory::Llm,
        config: None,
        credential_kind: ProviderCredentialKind::ApiKey,
        oauth_status: None,
        cached_model_count: 3,
    }
}

#[gpui::test]
fn an_account_cell_sits_under_its_own_column_header(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    cx.update(|_, cx| {
        desktop.app.update(cx, |app, cx| {
            app.dispatch(
                ChatAction::ProvidersLoaded {
                    providers: vec![provider("acme")],
                },
                cx,
            )
        });
    });
    go_settings(cx, &desktop);

    let header = cx
        .debug_bounds("accounts-head-1")
        .expect("the credential column header");
    let cell = cx
        .debug_bounds("account-acme-credential")
        .expect("the credential cell of the acme row");
    assert_eq!(
        header.origin.x, cell.origin.x,
        "the credential cell starts where its header does"
    );
    assert_eq!(
        header.size.width, cell.size.width,
        "and spans the same width"
    );
}
