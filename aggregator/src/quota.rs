use std::collections::{BTreeMap, HashMap};

use token_tracker_protocol::dashboard::{ChatId, QuotaEstimate};

use crate::database::dashboard::{ChatDeltaRow, CollectorAccountRow, QuotaHistoryRow};

const LOOKBACK_DAYS_MS: i64 = 30 * 86_400_000;
const RESET_JITTER_MS: i64 = 60_000;
const HOUR_MS: i64 = 3_600_000;

const ANTIGRAVITY_PROVIDER: &str = "antigravity";
const ANTIGRAVITY_GEMINI_GROUP: &str = "gemini-models";
const ANTIGRAVITY_CLAUDE_GPT_GROUP: &str = "claude-and-gpt-models";

/// One deduplicated quota observation for a single `(provider, account, limiter, window, time)` key.
struct QuotaSamplePoint {
    provider: String,
    account_id: Option<i64>,
    provider_account_id: Option<String>,
    quota_collector_id: Option<String>,
    account_key: String,
    quota_scope: String,
    limiter: String,
    window_name: String,
    time_ms: i64,
    min_used: f64,
    max_used: f64,
    min_reset: Option<i64>,
}

/// One validated same-window quota jump over `(start_ms, end_ms]`.
struct QuotaIncrease {
    provider: String,
    provider_lower: String,
    account_id: Option<i64>,
    provider_account_id: Option<String>,
    quota_collector_id: Option<String>,
    quota_scope: String,
    limiter: String,
    window_name: String,
    start_ms: i64,
    end_ms: i64,
    points: f64,
}

/// Aggregated activity for one chat during a single quota increase interval.
struct CandidateChat {
    chat: Option<ChatId>,
    eligible: bool,
    cost: Option<f64>,
}

/// Formats the account or quota-group label shared by quota cards and per-chat estimates.
pub fn account_label(
    provider: &str,
    account_id: Option<i64>,
    provider_account_id: Option<&str>,
    collector_id: Option<&str>,
) -> String {
    if provider.eq_ignore_ascii_case(ANTIGRAVITY_PROVIDER)
        && let Some(group_id) = provider_account_id
    {
        return match group_id.to_ascii_lowercase().as_str() {
            ANTIGRAVITY_GEMINI_GROUP => "Gemini Models".to_owned(),
            ANTIGRAVITY_CLAUDE_GPT_GROUP => "Claude and GPT models".to_owned(),
            _ => group_id.to_owned(),
        };
    }
    match account_id {
        Some(id) => format!("Account {id}"),
        None => format!("Collector {}", collector_id.unwrap_or_default()),
    }
}

/// Attributes quota increases over the last 30 days to active chats and rolls shares into UTC hours.
pub fn estimate_quota(
    quota_rows: &[QuotaHistoryRow],
    collector_accounts: &[CollectorAccountRow],
    chat_deltas: &[ChatDeltaRow],
    now_ms: i64,
) -> Vec<QuotaEstimate> {
    let inferred_accounts = infer_collector_accounts(collector_accounts);
    let samples = dedupe_samples(quota_rows);
    let increases = detect_increases(samples, now_ms - LOOKBACK_DAYS_MS);

    let mut hourly = BTreeMap::new();
    for increase in &increases {
        let account = account_label(
            &increase.provider,
            increase.account_id,
            increase.provider_account_id.as_deref(),
            increase.quota_collector_id.as_deref(),
        );
        let hour_ms = increase.end_ms.div_euclid(HOUR_MS) * HOUR_MS;

        for (chat, share) in attribute_increase(increase, chat_deltas, &inferred_accounts) {
            let key = (
                increase.provider.clone(),
                account.clone(),
                increase.limiter.clone(),
                increase.window_name.clone(),
                hour_ms,
                chat,
            );
            *hourly.entry(key).or_insert(0.0) += share;
        }
    }

    hourly
        .into_iter()
        .map(
            |((provider, account, limit, window, hour_ms, chat), points)| QuotaEstimate {
                provider,
                account,
                limit,
                window,
                hour_ms,
                chat,
                points,
            },
        )
        .collect()
}

/// Maps `(collector_id, provider_lower, quota_scope)` to an account ID only when unambiguously unique.
fn infer_collector_accounts(
    rows: &[CollectorAccountRow],
) -> HashMap<(String, String, String), i64> {
    #[derive(Clone, Copy)]
    enum AccountState {
        Unique(i64),
        Ambiguous,
    }

    let mut states: HashMap<(String, String, String), AccountState> = HashMap::new();
    for row in rows {
        let key = (
            row.collector_id.clone(),
            row.provider.to_ascii_lowercase(),
            quota_scope(&row.provider, row.provider_account_id.as_deref()),
        );
        match (states.get(&key).copied(), row.account_id) {
            (_, None) => {
                states.insert(key, AccountState::Ambiguous);
            }
            (None, Some(id)) => {
                states.insert(key, AccountState::Unique(id));
            }
            (Some(AccountState::Unique(existing)), Some(id)) if existing == id => {}
            (Some(_), Some(_)) => {
                states.insert(key, AccountState::Ambiguous);
            }
        }
    }

    states
        .into_iter()
        .filter_map(|(key, state)| match state {
            AccountState::Unique(id) => Some((key, id)),
            AccountState::Ambiguous => None,
        })
        .collect()
}

/// Collapses simultaneous readings of the same account from multiple machines and tracks min/max agreement.
fn dedupe_samples(rows: &[QuotaHistoryRow]) -> Vec<QuotaSamplePoint> {
    let mut grouped: BTreeMap<(String, String, String, String, i64), QuotaSamplePoint> =
        BTreeMap::new();

    for row in rows {
        let account_key = match row.account_id {
            Some(id) => format!("account:{id}"),
            None => format!("collector:{}", row.collector_id),
        };
        let key = (
            row.provider.clone(),
            account_key.clone(),
            row.limiter.clone(),
            row.window_name.clone(),
            row.time_ms,
        );

        match grouped.get_mut(&key) {
            Some(entry) => {
                entry.min_used = entry.min_used.min(row.used_percent);
                entry.max_used = entry.max_used.max(row.used_percent);
                match (entry.min_reset, row.resets_at_ms) {
                    (Some(existing), Some(new)) => entry.min_reset = Some(existing.min(new)),
                    (None, Some(new)) => entry.min_reset = Some(new),
                    _ => {}
                }
            }
            None => {
                let quota_collector_id = row.account_id.is_none().then(|| row.collector_id.clone());
                let quota_scope = quota_scope(&row.provider, row.provider_account_id.as_deref());
                grouped.insert(
                    key,
                    QuotaSamplePoint {
                        provider: row.provider.clone(),
                        account_id: row.account_id,
                        provider_account_id: row.provider_account_id.clone(),
                        quota_collector_id,
                        account_key,
                        quota_scope,
                        limiter: row.limiter.clone(),
                        window_name: row.window_name.clone(),
                        time_ms: row.time_ms,
                        min_used: row.used_percent,
                        max_used: row.used_percent,
                        min_reset: row.resets_at_ms,
                    },
                );
            }
        }
    }

    grouped.into_values().collect()
}

/// Finds consecutive same-window quota jumps with no conflicting readings at either endpoint.
fn detect_increases(samples: Vec<QuotaSamplePoint>, cutoff_ms: i64) -> Vec<QuotaIncrease> {
    let mut increases = Vec::new();
    for pair in samples.windows(2) {
        let [prev, curr] = pair else { continue };
        let same_series = prev.provider == curr.provider
            && prev.account_key == curr.account_key
            && prev.limiter == curr.limiter
            && prev.window_name == curr.window_name;
        if !same_series || curr.time_ms < cutoff_ms {
            continue;
        }
        if curr.min_used <= prev.min_used
            || curr.max_used != curr.min_used
            || prev.max_used != prev.min_used
        {
            continue;
        }
        let Some(reset) = curr.min_reset else {
            continue;
        };
        if reset <= curr.time_ms {
            continue;
        }
        let same_window = prev
            .min_reset
            .is_some_and(|prior| (reset - prior).abs() <= RESET_JITTER_MS)
            || (prev.min_used == 0.0 && prev.min_reset.is_none());
        if !same_window {
            continue;
        }

        increases.push(QuotaIncrease {
            provider_lower: curr.provider.to_ascii_lowercase(),
            provider: curr.provider.clone(),
            account_id: curr.account_id,
            provider_account_id: curr.provider_account_id.clone(),
            quota_collector_id: curr.quota_collector_id.clone(),
            quota_scope: curr.quota_scope.clone(),
            limiter: curr.limiter.clone(),
            window_name: curr.window_name.clone(),
            start_ms: prev.time_ms,
            end_ms: curr.time_ms,
            points: curr.min_used - prev.min_used,
        });
    }
    increases
}

/// Splits one quota jump across eligible chats by cost growth, falling back to unassigned on ambiguity.
fn attribute_increase(
    increase: &QuotaIncrease,
    chat_deltas: &[ChatDeltaRow],
    inferred_accounts: &HashMap<(String, String, String), i64>,
) -> Vec<(Option<ChatId>, f64)> {
    let mut candidates: BTreeMap<(String, String, Option<String>), CandidateChat> = BTreeMap::new();

    for delta in chat_deltas {
        if delta.observed_at_ms <= increase.start_ms || delta.observed_at_ms > increase.end_ms {
            continue;
        }
        let Some(resolved_account) = resolve_delta_account(increase, delta, inferred_accounts)
        else {
            continue;
        };

        let delta_eligible = delta
            .prior_tokens
            .is_some_and(|prior| delta.total_tokens > prior)
            && delta.session_id.is_some()
            && resolved_account.is_some()
            && resolved_account == increase.account_id;

        let valid_cost = delta
            .cost_delta
            .filter(|&cost| cost.is_finite() && cost > 0.0);

        let key = (
            delta.collector_id.clone(),
            delta.client.clone(),
            delta.session_id.clone(),
        );
        match candidates.get_mut(&key) {
            Some(entry) => {
                entry.eligible &= delta_eligible;
                entry.cost = match (entry.cost, valid_cost) {
                    (Some(sum), Some(cost)) => Some(sum + cost),
                    _ => None,
                };
            }
            None => {
                candidates.insert(
                    key,
                    CandidateChat {
                        chat: Some(ChatId {
                            collector: delta.collector_id.clone(),
                            client: delta.client.clone(),
                            session: delta.session_id.clone(),
                        }),
                        eligible: delta_eligible,
                        cost: valid_cost,
                    },
                );
            }
        }
    }

    let list: Vec<CandidateChat> = candidates.into_values().collect();
    if list.is_empty() || list.iter().any(|candidate| !candidate.eligible) {
        return vec![(None, increase.points)];
    }
    if list.len() == 1 {
        return vec![(list[0].chat.clone(), increase.points)];
    }

    let costs: Option<Vec<f64>> = list.iter().map(|candidate| candidate.cost).collect();
    let Some(costs) = costs else {
        return vec![(None, increase.points)];
    };
    let total: f64 = costs.iter().sum();
    if !total.is_finite() || total <= 0.0 {
        return vec![(None, increase.points)];
    }

    list.into_iter()
        .zip(costs)
        .map(|(candidate, cost)| (candidate.chat, increase.points * (cost / total)))
        .collect()
}

/// Returns `Some(resolved_account)` when `delta` is a candidate for `increase`, or `None` to exclude it.
fn resolve_delta_account(
    increase: &QuotaIncrease,
    delta: &ChatDeltaRow,
    inferred_accounts: &HashMap<(String, String, String), i64>,
) -> Option<Option<i64>> {
    if let Some(chat_account) = delta.account_id {
        return (Some(chat_account) == increase.account_id).then_some(Some(chat_account));
    }

    if !chat_matches_quota(increase, delta) {
        return None;
    }

    let inferred = if increase.provider_lower == ANTIGRAVITY_PROVIDER {
        antigravity_model_group(&delta.model, delta.model_provider.as_deref()).and_then(|group| {
            inferred_accounts
                .get(&(
                    delta.collector_id.clone(),
                    increase.provider_lower.clone(),
                    group.to_owned(),
                ))
                .copied()
        })
    } else {
        inferred_accounts
            .get(&(
                delta.collector_id.clone(),
                increase.provider_lower.clone(),
                String::new(),
            ))
            .copied()
    };

    if inferred.is_some() && inferred != increase.account_id {
        return None;
    }
    Some(inferred)
}

/// Checks whether a chat's client harness and model pool can consume quota from `increase`.
fn chat_matches_quota(increase: &QuotaIncrease, delta: &ChatDeltaRow) -> bool {
    if increase.provider_lower == ANTIGRAVITY_PROVIDER {
        if !is_antigravity_client(&delta.client) {
            return false;
        }
        return match antigravity_model_group(&delta.model, delta.model_provider.as_deref()) {
            Some(group) => group == increase.quota_scope,
            None => true,
        };
    }

    if is_antigravity_client(&delta.client) {
        return false;
    }
    client_matches_provider(&delta.client, &increase.provider_lower)
}

/// Matches a chat client harness to a subscription quota provider without cross-client contamination.
fn client_matches_provider(client: &str, provider_lower: &str) -> bool {
    let client_lower = client.to_ascii_lowercase();
    if client_lower == provider_lower {
        return true;
    }
    matches!(
        (provider_lower, client_lower.as_str()),
        ("anthropic", "claude" | "claude-code")
            | ("claude", "claude-code")
            | ("openai", "codex")
            | ("google", "gemini" | "gemini-cli")
            | ("gemini", "gemini-cli")
    )
}

/// Returns the sub-pool scope key for providers that split quota across model groups.
fn quota_scope(provider: &str, provider_account_id: Option<&str>) -> String {
    if provider.eq_ignore_ascii_case(ANTIGRAVITY_PROVIDER) {
        provider_account_id.unwrap_or_default().to_ascii_lowercase()
    } else {
        String::new()
    }
}

/// Returns true when the chat client belongs to Antigravity rather than a standalone provider CLI.
fn is_antigravity_client(client: &str) -> bool {
    matches!(
        client.to_ascii_lowercase().as_str(),
        "antigravity" | "antigravity-cli" | "antigravity-extension"
    )
}

/// Maps an Antigravity chat model to its quota pool, or `None` when the model family is unknown.
fn antigravity_model_group(model: &str, model_provider: Option<&str>) -> Option<&'static str> {
    let model_lower = model.to_ascii_lowercase();
    let provider_lower = model_provider.unwrap_or_default().to_ascii_lowercase();

    if model_lower.starts_with("gemini") || provider_lower == "google" {
        Some(ANTIGRAVITY_GEMINI_GROUP)
    } else if model_lower.starts_with("claude")
        || model_lower.starts_with("gpt")
        || matches!(provider_lower.as_str(), "anthropic" | "openai")
    {
        Some(ANTIGRAVITY_CLAUDE_GPT_GROUP)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies that another client using Anthropic models does not contaminate a Claude subscription quota.
    #[test]
    fn client_matching_prevents_cross_provider_contamination() {
        assert!(client_matches_provider("codex", "codex"));
        assert!(client_matches_provider("claude", "anthropic"));
        assert!(client_matches_provider("claude-code", "anthropic"));
        assert!(!client_matches_provider("opencode", "anthropic"));
        assert!(!client_matches_provider("cursor", "openai"));
    }

    /// Verifies that explicit chat account IDs disambiguate multiple accounts on the same collector.
    #[test]
    fn explicit_account_id_separates_multi_account_collector() {
        let now = 1_700_000_000_000_i64;
        let reset = now + 3_600_000;
        let quota_rows = vec![
            QuotaHistoryRow {
                collector_id: "laptop".into(),
                provider: "Codex".into(),
                account_id: Some(1),
                provider_account_id: Some("work".into()),
                limiter: String::new(),
                window_name: "5h".into(),
                time_ms: now - 60_000,
                resets_at_ms: Some(reset),
                used_percent: 10.0,
            },
            QuotaHistoryRow {
                collector_id: "laptop".into(),
                provider: "Codex".into(),
                account_id: Some(1),
                provider_account_id: Some("work".into()),
                limiter: String::new(),
                window_name: "5h".into(),
                time_ms: now,
                resets_at_ms: Some(reset),
                used_percent: 16.0,
            },
            QuotaHistoryRow {
                collector_id: "laptop".into(),
                provider: "Codex".into(),
                account_id: Some(2),
                provider_account_id: Some("personal".into()),
                limiter: String::new(),
                window_name: "5h".into(),
                time_ms: now - 60_000,
                resets_at_ms: Some(reset),
                used_percent: 20.0,
            },
            QuotaHistoryRow {
                collector_id: "laptop".into(),
                provider: "Codex".into(),
                account_id: Some(2),
                provider_account_id: Some("personal".into()),
                limiter: String::new(),
                window_name: "5h".into(),
                time_ms: now,
                resets_at_ms: Some(reset),
                used_percent: 24.0,
            },
        ];
        let collector_accounts = vec![
            CollectorAccountRow {
                collector_id: "laptop".into(),
                provider: "Codex".into(),
                account_id: Some(1),
                provider_account_id: Some("work".into()),
            },
            CollectorAccountRow {
                collector_id: "laptop".into(),
                provider: "Codex".into(),
                account_id: Some(2),
                provider_account_id: Some("personal".into()),
            },
        ];
        let chat_deltas = vec![
            ChatDeltaRow {
                collector_id: "laptop".into(),
                client: "codex".into(),
                session_id: Some("work-chat".into()),
                model: "gpt-5".into(),
                model_provider: Some("openai".into()),
                account_id: Some(1),
                observed_at_ms: now - 30_000,
                total_tokens: 200,
                prior_tokens: Some(100),
                cost_delta: Some(1.0),
            },
            ChatDeltaRow {
                collector_id: "laptop".into(),
                client: "codex".into(),
                session_id: Some("personal-chat".into()),
                model: "gpt-5".into(),
                model_provider: Some("openai".into()),
                account_id: Some(2),
                observed_at_ms: now - 20_000,
                total_tokens: 300,
                prior_tokens: Some(100),
                cost_delta: Some(2.0),
            },
        ];

        let estimates = estimate_quota(&quota_rows, &collector_accounts, &chat_deltas, now);
        let points_for = |account: &str, session: Option<&str>| -> f64 {
            estimates
                .iter()
                .filter(|e| {
                    e.account == account
                        && e.chat.as_ref().and_then(|c| c.session.as_deref()) == session
                })
                .map(|e| e.points)
                .sum()
        };

        assert!((points_for("Account 1", Some("work-chat")) - 6.0).abs() < 1e-9);
        assert!((points_for("Account 2", Some("personal-chat")) - 4.0).abs() < 1e-9);
    }
}
