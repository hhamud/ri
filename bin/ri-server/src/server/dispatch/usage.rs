//! WebSocket handlers for usage and balance queries — replaces GET /api/usage and GET /api/balance.

use super::session::DispatchCtx;
use crate::server::db::provider::ProvidersRepository;
use ri_sdk::protocol::{self, ServerMessage};

use std::collections::{HashMap, HashSet};

/// Handle `get_usage` — read usage records from the global in-memory store
/// and send aggregated counts as `UsageData`.
pub(crate) async fn handle_get_usage(ctx: &DispatchCtx<'_>) {
    let records = ctx.usage_store.records();
    let summary = summarize_usage(&records);

    let _ = ctx.tx.send(ServerMessage::UsageData {
        total_prompt_tokens: summary.total_prompt_tokens,
        total_completion_tokens: summary.total_completion_tokens,
        cache_hit_tokens: summary.total_cache_hit_tokens,
        cache_miss_tokens: summary.total_cache_miss_tokens,
        request_count: summary.request_count,
        model_costs: summary.model_costs,
        daily: summary.daily,
        recent: summary.recent,
    });
}

/// Handle `get_balance` — query provider balances (e.g. DeepSeek API) and
/// send them as `BalanceData`.
pub(crate) async fn handle_get_balance(ctx: &DispatchCtx<'_>) {
    let mut balances = Vec::new();
    let http_client = &ctx.http_client;
    let mut queried_accounts = HashSet::new();

    // Get providers from the global database
    let providers: Vec<ri_sdk::config::ProviderConfig> =
        ctx.db.get_providers().await.unwrap_or_default();

    // Query DeepSeek balance
    #[derive(serde::Deserialize)]
    struct DeepSeekBalanceResponse {
        is_available: bool,
        #[serde(default)]
        balance_infos: Vec<DeepSeekBalanceInfo>,
    }

    #[derive(serde::Deserialize)]
    struct DeepSeekBalanceInfo {
        currency: String,
        total_balance: String,
    }

    let targets: Vec<(String, String)> = providers
        .iter()
        .filter_map(|provider| {
            if !provider.api_url.contains("deepseek.com") {
                return None;
            }
            let key = provider.api_key.as_ref()?;
            let account_key = (provider.api_url.clone(), key.clone());
            queried_accounts
                .insert(account_key)
                .then(|| (provider.name.clone(), key.clone()))
        })
        .collect();
    let per_provider =
        futures::future::join_all(targets.into_iter().map(|(name, key)| async move {
            let mut found = Vec::new();
            match http_client
                .get("https://api.deepseek.com/user/balance")
                .header("Authorization", format!("Bearer {}", key))
                .send()
                .await
            {
                Ok(resp) => {
                    if let Ok(json) = resp.json::<DeepSeekBalanceResponse>().await {
                        if json.is_available {
                            for info in &json.balance_infos {
                                found.push(protocol::shared::ProviderBalance {
                                    provider: name.clone(),
                                    balance: info.total_balance.clone(),
                                    currency: info.currency.clone(),
                                });
                            }
                        }
                    }
                }
                Err(e) => {
                    log::warn!("Balance check failed for {}: {}", name, e);
                }
            }
            found
        }))
        .await;
    balances.extend(per_provider.into_iter().flatten());

    let _ = ctx.tx.send(ServerMessage::BalanceData {
        provider_balance: balances,
    });
}

// ── Usage summarization (extracted from usage_tracking.rs) ──

struct UsageSummary {
    total_prompt_tokens: u64,
    total_cache_hit_tokens: u64,
    total_cache_miss_tokens: u64,
    total_completion_tokens: u64,
    request_count: u64,
    model_costs: Vec<protocol::shared::ModelUsageCost>,
    daily: Vec<protocol::shared::DailyUsage>,
    recent: Vec<protocol::shared::UsageLogEntry>,
}

fn summarize_usage(records: &[crate::usage_tracking::UsageRecord]) -> UsageSummary {
    let mut total_prompt: u64 = 0;
    let mut total_cache_hit: u64 = 0;
    let mut total_cache_miss: u64 = 0;
    let mut total_completion: u64 = 0;
    let mut by_model: HashMap<String, protocol::shared::ModelUsageCost> = HashMap::new();
    let mut by_day: HashMap<String, protocol::shared::DailyUsage> = HashMap::new();

    for r in records {
        total_prompt += r.prompt_tokens as u64;
        total_cache_hit += r.cache_hit_tokens as u64;
        total_cache_miss += r.cache_miss_tokens as u64;
        total_completion += r.completion_tokens as u64;

        let model_entry =
            by_model
                .entry(r.model.clone())
                .or_insert_with(|| protocol::shared::ModelUsageCost {
                    model: r.model.clone(),
                    prompt_tokens: 0,
                    cache_hit_tokens: 0,
                    cache_miss_tokens: 0,
                    completion_tokens: 0,
                    cost: 0.0,
                });
        model_entry.prompt_tokens += r.prompt_tokens as u64;
        model_entry.cache_hit_tokens += r.cache_hit_tokens as u64;
        model_entry.cache_miss_tokens += r.cache_miss_tokens as u64;
        model_entry.completion_tokens += r.completion_tokens as u64;

        let date = if r.timestamp.len() >= 10 {
            &r.timestamp[..10]
        } else {
            r.timestamp.as_str()
        };
        let day_entry =
            by_day
                .entry(date.to_string())
                .or_insert_with(|| protocol::shared::DailyUsage {
                    date: date.to_string(),
                    cache_hit_tokens: 0,
                    cache_miss_tokens: 0,
                    completion_tokens: 0,
                });
        day_entry.cache_hit_tokens += r.cache_hit_tokens as u64;
        day_entry.cache_miss_tokens += r.cache_miss_tokens as u64;
        day_entry.completion_tokens += r.completion_tokens as u64;
    }

    let model_costs: Vec<_> = by_model.into_values().collect();
    let mut daily: Vec<_> = by_day.into_values().collect();
    daily.sort_by(|a, b| a.date.cmp(&b.date));

    let recent: Vec<protocol::shared::UsageLogEntry> = records
        .iter()
        .rev()
        .take(50)
        .map(|r| protocol::shared::UsageLogEntry {
            model: r.model.clone(),
            provider: r.provider.clone(),
            prompt_tokens: r.prompt_tokens,
            completion_tokens: r.completion_tokens,
            cache_hit_tokens: r.cache_hit_tokens,
            cache_miss_tokens: r.cache_miss_tokens,
            timestamp: r.timestamp.clone(),
            session_id: r.session_id.clone(),
        })
        .collect();

    UsageSummary {
        total_prompt_tokens: total_prompt,
        total_cache_hit_tokens: total_cache_hit,
        total_cache_miss_tokens: total_cache_miss,
        total_completion_tokens: total_completion,
        request_count: records.len() as u64,
        model_costs,
        daily,
        recent,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::usage_tracking::UsageRecord;

    #[allow(clippy::too_many_arguments)]
    fn rec(
        model: &str,
        provider: &str,
        prompt: u32,
        completion: u32,
        cache_hit: u32,
        cache_miss: u32,
        timestamp: &str,
        session_id: &str,
    ) -> UsageRecord {
        UsageRecord {
            model: model.to_string(),
            provider: provider.to_string(),
            prompt_tokens: prompt,
            completion_tokens: completion,
            cache_hit_tokens: cache_hit,
            cache_miss_tokens: cache_miss,
            timestamp: timestamp.to_string(),
            session_id: session_id.to_string(),
        }
    }

    #[test]
    fn summarize_usage_groups_models_days_and_recent() {
        let records = vec![
            rec("gpt-4", "openai", 10, 4, 1, 2, "2024-01-01T10:00:00Z", "s1"),
            rec("gpt-4", "openai", 20, 6, 3, 4, "2024-01-02T11:00:00Z", "s2"),
            rec(
                "claude",
                "anthropic",
                7,
                5,
                0,
                1,
                "2024-01-01T12:00:00Z",
                "s3",
            ),
        ];

        let summary = summarize_usage(&records);

        assert_eq!(summary.request_count, 3);
        assert_eq!(summary.total_prompt_tokens, 37);
        assert_eq!(summary.total_completion_tokens, 15);
        assert_eq!(summary.total_cache_hit_tokens, 4);
        assert_eq!(summary.total_cache_miss_tokens, 7);

        assert_eq!(summary.model_costs.len(), 2);
        let gpt = summary
            .model_costs
            .iter()
            .find(|m| m.model == "gpt-4")
            .expect("gpt-4 rollup");
        assert_eq!(gpt.prompt_tokens, 30);
        assert_eq!(gpt.completion_tokens, 10);
        assert_eq!(gpt.cache_hit_tokens, 4);
        assert_eq!(gpt.cache_miss_tokens, 6);
        assert_eq!(gpt.cost, 0.0);
        let claude = summary
            .model_costs
            .iter()
            .find(|m| m.model == "claude")
            .expect("claude rollup");
        assert_eq!(claude.prompt_tokens, 7);
        assert_eq!(claude.completion_tokens, 5);
        assert_eq!(claude.cache_hit_tokens, 0);
        assert_eq!(claude.cache_miss_tokens, 1);
        assert_eq!(claude.cost, 0.0);

        assert_eq!(summary.daily.len(), 2);
        assert_eq!(summary.daily[0].date, "2024-01-01");
        assert_eq!(summary.daily[0].cache_hit_tokens, 1);
        assert_eq!(summary.daily[0].cache_miss_tokens, 3);
        assert_eq!(summary.daily[0].completion_tokens, 9);
        assert_eq!(summary.daily[1].date, "2024-01-02");
        assert_eq!(summary.daily[1].cache_hit_tokens, 3);
        assert_eq!(summary.daily[1].cache_miss_tokens, 4);
        assert_eq!(summary.daily[1].completion_tokens, 6);

        assert_eq!(summary.recent.len(), 3);
        assert_eq!(summary.recent[0].session_id, "s3");
        assert_eq!(summary.recent[1].session_id, "s2");
        assert_eq!(summary.recent[2].session_id, "s1");
        assert_eq!(summary.recent[0].model, "claude");
        assert_eq!(summary.recent[0].provider, "anthropic");
    }
}
