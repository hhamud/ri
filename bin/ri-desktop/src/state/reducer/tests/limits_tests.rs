//! The Limits page's state: what a reply stores, and what an edit in progress
//! must not lose.

use super::*;
use ri_sdk::protocol::{LimitSource, LimitWindow, PlanKind, PlanLimits, PlanStatus, UsageWindow};

use crate::state::{AppPage, CeilingTarget, LimitsSnapshot};

fn window(
    window: LimitWindow,
    used: u64,
    ceiling: Option<u64>,
    clears_at: Option<i64>,
) -> UsageWindow {
    UsageWindow {
        window,
        used_tokens: used,
        requests: 1,
        ceiling_tokens: ceiling,
        clears_at,
        source: LimitSource::Local,
    }
}

fn plan(provider: &str, status: PlanStatus, windows: Vec<UsageWindow>) -> PlanLimits {
    PlanLimits {
        provider: provider.into(),
        kind: PlanKind::ApiKey,
        status,
        windows,
        note: None,
    }
}

#[test]
fn a_reply_replaces_the_page_and_stamps_when_it_landed() {
    let state = apply_action(
        AppState::default(),
        ChatAction::LimitsLoaded {
            plans: vec![plan(
                "anthropic",
                PlanStatus::Healthy,
                vec![window(
                    LimitWindow::FiveHour,
                    500,
                    Some(1_000),
                    Some(1_700_000_000),
                )],
            )],
            generated_at: 1_699_999_000,
        },
    );
    let snapshot = state.limits.expect("snapshot");
    assert_eq!(snapshot.plans.len(), 1);
    assert_eq!(snapshot.generated_at, 1_699_999_000);
    assert!(
        snapshot.received_at > 1_699_999_000,
        "stamped with the local clock"
    );
    // Freshly received, so the page says "just now" rather than a negative age.
    assert_eq!(snapshot.age_secs(snapshot.received_at), 0);
    assert_eq!(snapshot.age_secs(snapshot.received_at - 30), 0);
    assert_eq!(snapshot.age_secs(snapshot.received_at + 30), 30);
}

#[test]
fn a_reply_clears_the_last_save_error() {
    let state = AppState {
        limits_error: Some("“lots” is not a number".into()),
        ..AppState::default()
    };
    let state = apply_action(
        state,
        ChatAction::LimitsLoaded {
            plans: Vec::new(),
            generated_at: 0,
        },
    );
    assert_eq!(state.limits_error, None);
}

#[test]
fn the_editor_opens_clean_and_a_failed_save_leaves_it_open() {
    let target = CeilingTarget {
        provider: "anthropic".into(),
        window: LimitWindow::FiveHour,
    };
    let state = apply_action(
        AppState {
            limits_error: Some("stale".into()),
            ..AppState::default()
        },
        ChatAction::SetCeilingTarget {
            target: Some(target.clone()),
        },
    );
    assert_eq!(state.ceiling_target, Some(target.clone()));
    assert_eq!(
        state.limits_error, None,
        "an old complaint does not follow the editor"
    );

    // A rejected number keeps the editor (and the target) so it can be fixed,
    // rather than closing over a change that never happened.
    let state = apply_action(
        state,
        ChatAction::SetLimitsError {
            message: Some("a ceiling has to be greater than zero".into()),
        },
    );
    assert_eq!(state.ceiling_target, Some(target));
    assert!(state.limits_error.unwrap().contains("greater than zero"));
}

#[test]
fn opening_the_page_closes_the_header_menus() {
    let state = AppState {
        header_menu_open: true,
        model_menu_open: true,
        ..AppState::default()
    };
    let state = apply_action(
        state,
        ChatAction::SetPage {
            page: AppPage::Limits,
        },
    );
    assert_eq!(state.page, AppPage::Limits);
    assert!(!state.header_menu_open);
    assert!(!state.model_menu_open);
}

#[test]
fn leaving_the_page_closes_the_editor() {
    let state = apply_action(
        AppState::default(),
        ChatAction::SetCeilingTarget {
            target: Some(CeilingTarget {
                provider: "anthropic".into(),
                window: LimitWindow::FiveHour,
            }),
        },
    );
    let state = apply_action(
        state,
        ChatAction::SetPage {
            page: AppPage::Chat,
        },
    );
    assert_eq!(state.ceiling_target, None);
    assert_eq!(state.limits_error, None);
}

#[test]
fn the_ring_shows_the_active_providers_own_window_and_never_another_providers() {
    let snapshot = LimitsSnapshot {
        plans: vec![
            plan(
                "anthropic",
                PlanStatus::Healthy,
                vec![window(LimitWindow::FiveHour, 900, Some(1_000), None)],
            ),
            // An API key: the server sends it no windows, because it is billed
            // by the token rather than against a rolling window.
            plan("openai", PlanStatus::PerToken, Vec::new()),
        ],
        generated_at: 0,
        received_at: 0,
    };
    let own = snapshot
        .ring_window(Some("anthropic"))
        .expect("its own meter");
    assert_eq!(own.used_ratio(), Some(0.9));
    assert_eq!(
        snapshot.ring_window(Some("openai")),
        None,
        "a provider with no window must not borrow another provider's figure"
    );
    assert_eq!(snapshot.ring_window(None), None, "no active model, no ring");
    assert_eq!(
        snapshot.ring_window(Some("missing")),
        None,
        "an unknown provider has nothing to draw"
    );
}

#[test]
fn the_next_reset_is_the_soonest_across_every_provider() {
    let snapshot = LimitsSnapshot {
        plans: vec![
            plan(
                "slow",
                PlanStatus::Healthy,
                vec![window(
                    LimitWindow::Weekly,
                    10,
                    Some(100),
                    Some(1_700_100_000),
                )],
            ),
            plan(
                "soon",
                PlanStatus::Healthy,
                vec![window(
                    LimitWindow::FiveHour,
                    10,
                    Some(100),
                    Some(1_700_000_500),
                )],
            ),
        ],
        generated_at: 0,
        received_at: 1_700_000_000,
    };
    let (provider, window, at) = snapshot.next_reset().expect("a reset");
    assert_eq!(provider, "soon");
    assert_eq!(window, LimitWindow::FiveHour);
    assert_eq!(at, 1_700_000_500);
}

#[test]
fn an_empty_window_does_not_get_a_reset() {
    let snapshot = LimitsSnapshot {
        plans: vec![plan(
            "idle",
            PlanStatus::NoData,
            vec![window(LimitWindow::FiveHour, 0, Some(100), None)],
        )],
        generated_at: 0,
        received_at: 0,
    };
    assert_eq!(snapshot.next_reset(), None);
}

#[test]
fn the_composer_ring_follows_the_most_constrained_metered_window() {
    let snapshot = LimitsSnapshot {
        plans: vec![
            plan(
                "anthropic",
                PlanStatus::NearLimit,
                vec![
                    window(LimitWindow::FiveHour, 900, Some(1_000), None),
                    window(LimitWindow::Weekly, 100, None, None),
                ],
            ),
            plan(
                "openai",
                PlanStatus::Unmetered,
                vec![window(LimitWindow::FiveHour, 5_000, None, None)],
            ),
        ],
        generated_at: 0,
        received_at: 0,
    };
    let (plan, window) = snapshot.tightest_window().expect("a window");
    assert_eq!(plan.provider, "anthropic");
    assert_eq!(window.window, LimitWindow::FiveHour);
    assert_eq!(window.used_ratio(), Some(0.9));
    assert!(snapshot.plan("openai").is_some());
    assert!(snapshot.plan("missing").is_none());
}

#[test]
fn a_provider_with_no_ceiling_never_wins_the_tightest_window() {
    // Everything unmetered: there is no "tightest", so the ring stays empty
    // rather than picking whichever provider happens to be first.
    let snapshot = LimitsSnapshot {
        plans: vec![plan(
            "openai",
            PlanStatus::Unmetered,
            vec![window(LimitWindow::FiveHour, 9_000, None, None)],
        )],
        generated_at: 0,
        received_at: 0,
    };
    let (_, window) = snapshot.tightest_window().expect("a window to describe");
    assert!(window.used_ratio().is_none());
    assert!(!window.is_spent());
}
