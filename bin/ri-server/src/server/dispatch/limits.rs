//! The Limits page: rolling-window accounting per provider.
//!
//! Providers meter subscriptions over rolling windows — a five-hour one that
//! clears itself and a weekly one that does not — and RI can only report what it
//! saw. So every window here is summed from RI's own usage records, and every
//! window carries [`LimitSource`] saying so. A percentage exists only when the
//! user set a ceiling for that window: without one there is no denominator, and
//! the page says "no ceiling" instead of drawing a number that looks measured.
//!
//! The windows belong to subscriptions. An API key is billed by the token and a
//! local model is not billed at all: neither is throttled against a five-hour or
//! weekly window, so [`PlanKind::windows`] gives them none and their card says
//! "per token" rather than drawing an empty meter.
//!
//! Ceilings are tokens, not currency: the usage store counts tokens, and RI has
//! no per-model price to divide them by offline.

use super::session::DispatchCtx;
use crate::server::db::provider::ProvidersRepository;
use crate::usage_tracking::UsageRecord;
use ri_sdk::config::{OAuthStatus, ProviderCategory, ProviderCredentialKind, ProviderSummary};
use ri_sdk::protocol::{
    LimitSource, LimitWindow, PlanKind, PlanLimits, PlanStatus, ServerMessage, UsageWindow,
};
use std::collections::HashMap;

/// A window is "near" its ceiling in its last eighth, matching the mark the
/// design draws at 85%.
const NEAR_LIMIT_RATIO: f64 = 0.85;

pub(crate) async fn handle_get_limits(ctx: &DispatchCtx<'_>) {
    let plans = collect_plans(ctx).await;
    let _ = ctx.tx.send(ServerMessage::LimitsData {
        plans,
        generated_at: now_secs(),
    });
}

pub(crate) async fn handle_set_provider_ceiling(
    ctx: &DispatchCtx<'_>,
    provider: &str,
    window: LimitWindow,
    tokens: Option<u64>,
) {
    // Unknown providers are refused rather than stored: a ceiling on a name that
    // does not exist would never be shown, and would outlive a rename of the one
    // that does.
    let summaries = ctx.db.get_provider_summaries().await.unwrap_or_default();
    let Some(summary) = summaries.iter().find(|p| p.name == provider) else {
        let _ = ctx.tx.send(ServerMessage::error(
            ri_sdk::protocol::ErrorCode::InvalidRequest,
            format!("Provider '{provider}' was not found"),
        ));
        return;
    };
    // A ceiling is only stored against a window the connection actually has, so
    // a stale or hand-written request cannot leave a number on the page that no
    // meter will ever read.
    if let Some(refusal) = ceiling_refusal(summary, window) {
        let _ = ctx.tx.send(ServerMessage::error(
            ri_sdk::protocol::ErrorCode::InvalidRequest,
            refusal,
        ));
        return;
    }
    if let Err(error) = ctx.db.set_provider_ceiling(provider, window, tokens).await {
        log::warn!("storing ceiling for {provider} failed: {error}");
    }
    // Answer with the stored state, so the page can only ever show what landed.
    let plans = collect_plans(ctx).await;
    let _ = ctx.tx.send(ServerMessage::LimitsData {
        plans,
        generated_at: now_secs(),
    });
}

async fn collect_plans(ctx: &DispatchCtx<'_>) -> Vec<PlanLimits> {
    let (summaries_res, ceilings_res) =
        tokio::join!(ctx.db.get_provider_summaries(), ctx.db.provider_ceilings());
    let summaries = summaries_res.unwrap_or_default();
    let ceilings = ceilings_res.unwrap_or_default();
    let records = ctx.usage_store.records();
    build_plans(&summaries, &ceilings, &records, now_secs())
}

/// Why this provider cannot hold a ceiling on `window`, if it cannot.
///
/// Only a subscription is metered over a window, so a ceiling on an API key or a
/// local model would be a number the page never draws.
fn ceiling_refusal(provider: &ProviderSummary, window: LimitWindow) -> Option<String> {
    let kind = plan_kind(provider);
    (!kind.meters(window)).then(|| {
        format!(
            "Provider '{}' has no {}: {} is billed by the token, not over a window",
            provider.name,
            window.label(),
            kind.as_str()
        )
    })
}

fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Tokens and requests a provider used inside one window, and the moment the
/// window started holding that usage.
#[derive(Debug, Default, PartialEq, Eq)]
struct WindowTotals {
    used_tokens: u64,
    requests: u64,
    /// Timestamp of the oldest record still inside the window. The window clears
    /// one period after it: nothing older is holding it open.
    oldest: Option<i64>,
}

/// Sum one provider's records over `window`, ending now.
///
/// A record outside `(now - period, now]` is not in the window. Future-dated
/// records are excluded too: a clock skew must not pin a window open forever.
fn sum_window(
    records: &[UsageRecord],
    provider: &str,
    window: LimitWindow,
    now: i64,
) -> WindowTotals {
    let since = now - window.period_secs();
    let mut totals = WindowTotals::default();
    for record in records.iter().filter(|r| r.provider == provider) {
        let Some(at) = record_secs(record) else {
            // An unparseable timestamp is not evidence of use in any window.
            continue;
        };
        if at <= since || at > now {
            continue;
        }
        totals.used_tokens += record.prompt_tokens as u64
            + record.completion_tokens as u64
            + record.cache_hit_tokens as u64
            + record.cache_miss_tokens as u64;
        totals.requests += 1;
        totals.oldest = Some(totals.oldest.map_or(at, |oldest| oldest.min(at)));
    }
    totals
}

fn record_secs(record: &UsageRecord) -> Option<i64> {
    chrono::DateTime::parse_from_rfc3339(&record.timestamp)
        .ok()
        .map(|at| at.timestamp())
}

/// One provider's card: the windows its kind is metered in, a status, and why
/// the status says what it says.
fn build_plan(
    provider: &ProviderSummary,
    ceilings: &HashMap<(String, LimitWindow), u64>,
    records: &[UsageRecord],
    now: i64,
) -> PlanLimits {
    let kind = plan_kind(provider);
    let windows: Vec<UsageWindow> = kind
        .windows()
        .iter()
        .copied()
        .map(|window| {
            let totals = sum_window(records, &provider.name, window, now);
            UsageWindow {
                window,
                used_tokens: totals.used_tokens,
                requests: totals.requests,
                ceiling_tokens: ceilings.get(&(provider.name.clone(), window)).copied(),
                clears_at: totals.oldest.map(|at| at + window.period_secs()),
                source: LimitSource::Local,
            }
        })
        .collect();

    let status = plan_status(provider, kind, &windows);
    let note = plan_note(kind, status, &windows);

    PlanLimits {
        provider: provider.name.clone(),
        kind,
        status,
        windows,
        note,
    }
}

fn build_plans(
    providers: &[ProviderSummary],
    ceilings: &HashMap<(String, LimitWindow), u64>,
    records: &[UsageRecord],
    now: i64,
) -> Vec<PlanLimits> {
    let mut plans: Vec<PlanLimits> = providers
        .iter()
        .filter(|p| p.category == ProviderCategory::Llm)
        .map(|p| build_plan(p, ceilings, records, now))
        .collect();
    // Busiest first, so the connection closest to its ceiling is the one read
    // first; untouched providers fall to the bottom in name order.
    plans.sort_by(|a, b| {
        let share = |plan: &PlanLimits| plan.tightest().and_then(|w| w.used_ratio()).unwrap_or(0.0);
        share(b)
            .partial_cmp(&share(a))
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.provider.cmp(&b.provider))
    });
    plans
}

/// A subscription is an OAuth grant, an API key is a key, everything else is
/// local.
fn plan_kind(provider: &ProviderSummary) -> PlanKind {
    match provider.credential_kind {
        ProviderCredentialKind::OAuth => PlanKind::Subscription,
        ProviderCredentialKind::ApiKey => PlanKind::ApiKey,
        ProviderCredentialKind::None => {
            let url = provider.api_url.to_ascii_lowercase();
            if url.contains("localhost") || url.contains("127.0.0.1") {
                PlanKind::Local
            } else {
                PlanKind::ApiKey
            }
        }
    }
}

/// Credential state outranks usage: a provider that cannot be reached has no
/// meaningful percentage, whatever its records say.
fn plan_status(provider: &ProviderSummary, kind: PlanKind, windows: &[UsageWindow]) -> PlanStatus {
    // A local model is reachable without a credential and is not billed, so the
    // two checks below do not apply to it.
    if kind == PlanKind::Local {
        return PlanStatus::PerToken;
    }
    if !provider.has_credential() {
        return PlanStatus::CredentialMissing;
    }
    if matches!(
        provider.oauth_status,
        Some(OAuthStatus::Expired) | Some(OAuthStatus::ReauthRequired)
    ) {
        return PlanStatus::SignedOut;
    }
    // No window, no headroom to report: an API key is billed by the token.
    if windows.is_empty() {
        return PlanStatus::PerToken;
    }
    let metered: Vec<&UsageWindow> = windows
        .iter()
        .filter(|w| w.used_ratio().is_some())
        .collect();
    if metered.iter().any(|w| w.is_spent()) {
        return PlanStatus::Reached;
    }
    if metered.iter().any(|w| {
        w.used_ratio()
            .is_some_and(|ratio| f64::from(ratio) >= NEAR_LIMIT_RATIO)
    }) {
        return PlanStatus::NearLimit;
    }
    if metered.is_empty() {
        let counted = windows.iter().any(|w| w.requests > 0);
        return if counted {
            PlanStatus::Unmetered
        } else {
            PlanStatus::NoData
        };
    }
    PlanStatus::Healthy
}

/// The line under the meters: only what the numbers themselves cannot say.
fn plan_note(kind: PlanKind, status: PlanStatus, windows: &[UsageWindow]) -> Option<String> {
    match status {
        PlanStatus::CredentialMissing => Some("No credential — add one in Settings → Providers.".into()),
        PlanStatus::SignedOut => Some("The grant expired. Sign in again to use this provider.".into()),
        PlanStatus::NoData => Some("Nothing recorded in either window yet.".into()),
        // The card already says it has no window; this says where the counts
        // went instead.
        PlanStatus::PerToken => Some(match kind {
            PlanKind::Local => "A local model has no rate limit. What it ran is still counted on Usage.".into(),
            _ => "Billed by the token, not against a window. What it used is counted on Usage.".into(),
        }),
        PlanStatus::Reached => {
            let spent = windows.iter().find(|w| w.is_spent())?;
            Some(format!(
                "{} is spent. Clear it, or raise the ceiling, before sending more.",
                spent.window.label()
            ))
        }
        PlanStatus::Unmetered => Some(
            "RI counts what it sends; the provider publishes no window data, so set a ceiling to see headroom."
                .into(),
        ),
        PlanStatus::Healthy | PlanStatus::NearLimit => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ri_sdk::config::ProviderSummary;
    use tokio::sync::mpsc;

    const NOW: i64 = 1_700_000_000;

    fn provider(
        name: &str,
        kind: ProviderCredentialKind,
        oauth: Option<OAuthStatus>,
    ) -> ProviderSummary {
        ProviderSummary {
            name: name.into(),
            api_url: "https://api.example/v1".into(),
            category: ProviderCategory::Llm,
            config: None,
            credential_kind: kind,
            oauth_status: oauth,
            cached_model_count: 0,
        }
    }

    fn record(provider: &str, tokens: u32, ago_secs: i64) -> UsageRecord {
        let at = chrono::DateTime::from_timestamp(NOW - ago_secs, 0).expect("valid instant");
        UsageRecord {
            model: "m".into(),
            provider: provider.into(),
            prompt_tokens: tokens,
            completion_tokens: 0,
            cache_hit_tokens: 0,
            cache_miss_tokens: 0,
            timestamp: at.to_rfc3339(),
            session_id: "s".into(),
        }
    }

    fn ceilings(entries: &[(&str, LimitWindow, u64)]) -> HashMap<(String, LimitWindow), u64> {
        entries
            .iter()
            .map(|(p, w, t)| (((*p).to_string(), *w), *t))
            .collect()
    }

    #[test]
    fn a_window_sums_only_what_still_falls_inside_it() {
        let records = vec![
            // Inside the 5-hour window.
            record("a", 100, 60),
            // Just outside it, but inside the week.
            record("a", 1_000, 5 * 3600 + 1),
            // Outside both.
            record("a", 10_000, 8 * 24 * 3600),
            // A different provider never contributes.
            record("b", 7, 60),
        ];
        let five = sum_window(&records, "a", LimitWindow::FiveHour, NOW);
        assert_eq!(five.used_tokens, 100);
        assert_eq!(five.requests, 1);
        let week = sum_window(&records, "a", LimitWindow::Weekly, NOW);
        assert_eq!(week.used_tokens, 1_100);
        assert_eq!(week.requests, 2);
    }

    #[test]
    fn a_window_clears_one_period_after_its_oldest_record() {
        let records = vec![record("a", 100, 3 * 3600), record("a", 100, 60)];
        let five = sum_window(&records, "a", LimitWindow::FiveHour, NOW);
        assert_eq!(
            five.oldest
                .map(|at| at + LimitWindow::FiveHour.period_secs()),
            Some(NOW - 3 * 3600 + 5 * 3600),
            "the window clears when the first thing holding it open ages out"
        );
    }

    #[test]
    fn nothing_inside_the_window_means_no_reset_to_wait_for() {
        let records = vec![record("a", 100, 9 * 24 * 3600)];
        let window = sum_window(&records, "a", LimitWindow::Weekly, NOW);
        assert_eq!(window.requests, 0);
        assert_eq!(window.oldest, None);
    }

    #[test]
    fn future_dated_records_are_not_counted() {
        // A clock skew must not pin a window open indefinitely.
        let mut skewed = record("a", 500, 0);
        skewed.timestamp = chrono::DateTime::from_timestamp(NOW + 3_600, 0)
            .unwrap()
            .to_rfc3339();
        let window = sum_window(&[skewed], "a", LimitWindow::FiveHour, NOW);
        assert_eq!(window.used_tokens, 0);
    }

    #[test]
    fn counted_usage_without_a_ceiling_is_unmetered_not_healthy() {
        let records = vec![record("a", 100, 60)];
        let plan = build_plan(
            &provider("a", ProviderCredentialKind::OAuth, None),
            &HashMap::new(),
            &records,
            NOW,
        );
        assert_eq!(plan.status, PlanStatus::Unmetered);
        assert_eq!(plan.windows.len(), 2);
        assert!(plan.windows.iter().all(|w| w.used_ratio().is_none()));
        assert!(
            plan.note.is_some(),
            "the card has to explain the missing percentage"
        );
    }

    #[test]
    fn a_ceiling_turns_counts_into_a_percentage_and_a_status() {
        let records = vec![record("a", 680, 60)];
        let plan = build_plan(
            &provider("a", ProviderCredentialKind::OAuth, None),
            &ceilings(&[("a", LimitWindow::FiveHour, 1_000)]),
            &records,
            NOW,
        );
        let five = &plan.windows[0];
        assert_eq!(five.window, LimitWindow::FiveHour);
        assert!((five.used_ratio().unwrap() - 0.68).abs() < 1e-6);
        assert_eq!(plan.status, PlanStatus::Healthy);
    }

    #[test]
    fn the_last_eighth_reads_as_near_limit_and_passing_the_ceiling_reads_as_reached() {
        let near = build_plan(
            &provider("a", ProviderCredentialKind::OAuth, None),
            &ceilings(&[("a", LimitWindow::FiveHour, 1_000)]),
            &[record("a", 900, 60)],
            NOW,
        );
        assert_eq!(near.status, PlanStatus::NearLimit);

        let spent = build_plan(
            &provider("a", ProviderCredentialKind::OAuth, None),
            &ceilings(&[("a", LimitWindow::FiveHour, 1_000)]),
            &[record("a", 1_000, 60)],
            NOW,
        );
        assert_eq!(spent.status, PlanStatus::Reached);
        assert!(spent.tightest().is_some_and(|w| w.is_spent()));
        assert!(spent.note.unwrap().contains("5-hour window"));
    }

    #[test]
    fn an_unreachable_provider_reports_its_credential_state_before_its_numbers() {
        let records = vec![record("a", 10, 60)];
        let missing = build_plan(
            &provider("a", ProviderCredentialKind::None, None),
            &HashMap::new(),
            &records,
            NOW,
        );
        assert_eq!(missing.status, PlanStatus::CredentialMissing);

        let signed_out = build_plan(
            &provider(
                "a",
                ProviderCredentialKind::OAuth,
                Some(OAuthStatus::Expired),
            ),
            &HashMap::new(),
            &records,
            NOW,
        );
        assert_eq!(signed_out.status, PlanStatus::SignedOut);
    }

    #[test]
    fn oauth_grants_are_subscriptions_and_keys_are_api_keys() {
        assert_eq!(
            plan_kind(&provider("a", ProviderCredentialKind::OAuth, None)),
            PlanKind::Subscription
        );
        assert_eq!(
            plan_kind(&provider("a", ProviderCredentialKind::ApiKey, None)),
            PlanKind::ApiKey
        );
        let mut local = provider("a", ProviderCredentialKind::None, None);
        local.api_url = "http://localhost:11434/v1".into();
        assert_eq!(plan_kind(&local), PlanKind::Local);
    }

    #[test]
    fn plans_are_ordered_by_how_close_they_are_to_a_ceiling() {
        let records = vec![record("quiet", 10, 60), record("busy", 900, 60)];
        let plans = build_plans(
            &[
                provider("quiet", ProviderCredentialKind::OAuth, None),
                provider("busy", ProviderCredentialKind::OAuth, None),
                provider("untouched", ProviderCredentialKind::OAuth, None),
            ],
            &ceilings(&[
                ("quiet", LimitWindow::FiveHour, 1_000),
                ("busy", LimitWindow::FiveHour, 1_000),
            ]),
            &records,
            NOW,
        );
        assert_eq!(
            plans
                .iter()
                .map(|p| p.provider.as_str())
                .collect::<Vec<_>>(),
            vec!["busy", "quiet", "untouched"]
        );
        assert_eq!(plans[2].status, PlanStatus::NoData);
    }

    #[test]
    fn an_api_key_has_no_windows_and_reads_as_per_token() {
        // Records that would fill both windows for a subscription.
        let records = vec![record("a", 600_000, 60), record("a", 400_000, 6 * 3600)];
        let plan = build_plan(
            &provider("a", ProviderCredentialKind::ApiKey, None),
            &ceilings(&[
                ("a", LimitWindow::FiveHour, 1_000_000),
                ("a", LimitWindow::Weekly, 5_000_000),
            ]),
            &records,
            NOW,
        );
        assert_eq!(plan.kind, PlanKind::ApiKey);
        assert!(
            plan.windows.is_empty(),
            "an API key is billed by the token: no window, so no meter"
        );
        assert_eq!(plan.status, PlanStatus::PerToken);
        assert!(plan.tightest().is_none());
        assert!(plan.next_reset().is_none());
        let note = plan.note.unwrap();
        assert!(note.contains("by the token"), "{note}");
        assert!(
            !note.contains("5-hour"),
            "the note must not name a window the provider does not have"
        );
    }

    #[test]
    fn a_local_model_has_no_windows_either() {
        let mut local = provider("ollama", ProviderCredentialKind::None, None);
        local.api_url = "http://localhost:11434/v1".into();
        let plan = build_plan(&local, &HashMap::new(), &[], NOW);
        assert_eq!(plan.kind, PlanKind::Local);
        assert!(plan.windows.is_empty());
        assert_eq!(plan.status, PlanStatus::PerToken);
    }

    #[test]
    fn a_subscription_keeps_both_windows() {
        let plan = build_plan(
            &provider("anthropic", ProviderCredentialKind::OAuth, None),
            &HashMap::new(),
            &[],
            NOW,
        );
        assert_eq!(
            plan.windows.iter().map(|w| w.window).collect::<Vec<_>>(),
            vec![LimitWindow::FiveHour, LimitWindow::Weekly]
        );
    }

    #[test]
    fn a_ceiling_is_refused_on_a_window_the_connection_does_not_have() {
        let key = provider("openai", ProviderCredentialKind::ApiKey, None);
        for window in LimitWindow::ALL {
            let refusal = ceiling_refusal(&key, window).expect("refused");
            assert!(refusal.contains("openai"), "{refusal}");
            assert!(refusal.contains(window.label()), "{refusal}");
            assert!(refusal.contains("by the token"), "{refusal}");
        }
        assert!(
            ceiling_refusal(
                &provider("anthropic", ProviderCredentialKind::OAuth, None),
                LimitWindow::FiveHour
            )
            .is_none(),
            "a subscription can be given a ceiling on the window it has"
        );
    }

    /// The dispatch harness from `panel`'s tests: a real SQLite database and a
    /// real channel, so a request here goes through the same handler the server
    /// runs rather than a pure function that stands in for it.
    async fn world_with_providers(
        rows: &[(&str, Option<&str>)],
        oauth: &[&str],
    ) -> super::super::panel::tests::World {
        let world = super::super::panel::tests::World::open().await;
        for (name, key) in rows {
            sqlx::query(
                "INSERT INTO providers (name, api_url, api_key, category) VALUES (?, ?, ?, 'llm')",
            )
            .bind(name)
            .bind("https://api.example/v1")
            .bind(key)
            .execute(world.db.pool())
            .await
            .expect("provider row");
        }
        for name in oauth {
            sqlx::query(
                "INSERT INTO provider_oauth_credentials
                 (provider_name, access_token, refresh_token, expires_at, token_endpoint,
                  client_id, redirect_uri, reauth_required)
                 VALUES (?, 'access', 'refresh', ?, 'https://example/token', 'client', 'https://redirect', 0)",
            )
            .bind(name)
            .bind(now_secs() + 3600)
            .execute(world.db.pool())
            .await
            .expect("oauth row");
        }
        world
    }

    fn refusal(reply: Result<ServerMessage, mpsc::error::TryRecvError>) -> (String, String) {
        match reply {
            Ok(ServerMessage::Error { code, message }) => (format!("{code:?}"), message),
            other => panic!("expected a refusal, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn a_ceiling_on_a_window_the_provider_lacks_is_refused_and_lands_nowhere() {
        let mut world = world_with_providers(&[("openai", Some("sk-test"))], &[]).await;
        for window in LimitWindow::ALL {
            handle_set_provider_ceiling(&world.ctx(), "openai", window, Some(1_000)).await;
            let (code, message) = refusal(world.rx.try_recv());
            assert_eq!(code, "InvalidRequest", "{message}");
            assert!(message.contains("by the token"), "{message}");
            assert!(message.contains(window.label()), "{message}");
            assert!(
                world.rx.try_recv().is_err(),
                "a refused ceiling must not be answered with limits data"
            );
        }
        assert!(
            world.db.provider_ceilings().await.unwrap().is_empty(),
            "a refused ceiling must not be stored"
        );
    }

    #[tokio::test]
    async fn a_ceiling_on_a_subscription_is_stored_and_answered_with_the_plan() {
        let mut world = world_with_providers(&[("anthropic", None)], &["anthropic"]).await;
        handle_set_provider_ceiling(
            &world.ctx(),
            "anthropic",
            LimitWindow::FiveHour,
            Some(2_000_000),
        )
        .await;
        let plans = match world.rx.try_recv() {
            Ok(ServerMessage::LimitsData { plans, .. }) => plans,
            other => panic!("expected the stored state, got {other:?}"),
        };
        assert_eq!(plans.len(), 1);
        let five = plans[0]
            .windows
            .iter()
            .find(|w| w.window == LimitWindow::FiveHour)
            .expect("the five-hour window a subscription has");
        assert_eq!(five.ceiling_tokens, Some(2_000_000));
        assert_eq!(five.used_ratio(), Some(0.0));
        assert_eq!(
            plans[0]
                .windows
                .iter()
                .find(|w| w.window == LimitWindow::Weekly)
                .expect("the weekly window")
                .ceiling_tokens,
            None,
            "only the window that was asked for gets a ceiling"
        );

        let stored = world.db.provider_ceilings().await.unwrap();
        assert_eq!(
            stored.get(&("anthropic".to_string(), LimitWindow::FiveHour)),
            Some(&2_000_000)
        );

        // Clearing is an explicit absence, and the reply already reflects it.
        handle_set_provider_ceiling(&world.ctx(), "anthropic", LimitWindow::FiveHour, None).await;
        assert!(world.db.provider_ceilings().await.unwrap().is_empty());
        match world.rx.try_recv() {
            Ok(ServerMessage::LimitsData { plans, .. }) => {
                assert_eq!(plans[0].status, PlanStatus::NoData);
            }
            other => panic!("expected limits data, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn a_ceiling_on_an_unknown_provider_is_refused_rather_than_stored() {
        let mut world = world_with_providers(&[("openai", Some("sk-test"))], &[]).await;
        handle_set_provider_ceiling(&world.ctx(), "ghost", LimitWindow::Weekly, Some(5)).await;
        let (code, message) = refusal(world.rx.try_recv());
        assert_eq!(code, "InvalidRequest", "{message}");
        assert!(message.contains("ghost"), "{message}");
        assert!(world.db.provider_ceilings().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_ceiling_on_a_local_model_is_refused_for_the_same_reason() {
        let world = {
            let world = world_with_providers(&[], &[]).await;
            sqlx::query(
                "INSERT INTO providers (name, api_url, api_key, category)
                 VALUES ('ollama', 'http://localhost:11434/v1', NULL, 'llm')",
            )
            .execute(world.db.pool())
            .await
            .expect("local provider row");
            world
        };
        let mut world = world;
        handle_set_provider_ceiling(&world.ctx(), "ollama", LimitWindow::FiveHour, Some(10)).await;
        let (_, message) = refusal(world.rx.try_recv());
        assert!(message.contains("local"), "{message}");
        assert!(world.db.provider_ceilings().await.unwrap().is_empty());
        assert_eq!(
            build_plans(
                &world.db.get_provider_summaries().await.unwrap(),
                &HashMap::new(),
                &[],
                now_secs()
            )[0]
            .status,
            PlanStatus::PerToken,
            "and it reads as per token rather than asking for a credential"
        );
    }

    #[test]
    fn only_llm_providers_get_a_limits_card() {
        let mut misc = provider("fastmail", ProviderCredentialKind::ApiKey, None);
        misc.category = ProviderCategory::Misc;
        let plans = build_plans(
            &[provider("llm", ProviderCredentialKind::ApiKey, None), misc],
            &HashMap::new(),
            &[],
            NOW,
        );
        assert_eq!(plans.len(), 1);
        assert_eq!(plans[0].provider, "llm");
    }
}
