use std::collections::{BTreeMap, HashMap};

use token_tracker_protocol::dashboard::{ChatId, QuotaEstimate, SubscriptionValue};

use crate::database::dashboard::{ChatDeltaRow, CollectorAccountRow, QuotaHistoryRow};

const LOOKBACK_DAYS_MS: i64 = 30 * 86_400_000;
const RESET_JITTER_MS: i64 = 60_000;
const HOUR_MS: i64 = 3_600_000;
const MAX_FRESH_WINDOW_GAP_MS: i64 = HOUR_MS;
const WEEK_MINUTES: i64 = 7 * 24 * 60;
const WEEKS_PER_MONTH: f64 = 30.0 / 7.0;
const MIN_CONFIDENT_SAMPLES: usize = 3;
const MIN_CONFIDENT_POINTS: f64 = 5.0;
const MIN_CONFIDENT_CORRELATION: f64 = 0.7;
const MAX_CONFIDENT_RATE_CV: f64 = 0.5;

const ANTIGRAVITY_PROVIDER: &str = "antigravity";
const ANTIGRAVITY_GEMINI_GROUP: &str = "gemini-models";
const ANTIGRAVITY_CLAUDE_GPT_GROUP: &str = "claude-and-gpt-models";

/// Combined per-chat quota attribution and per-window subscription value extrapolation.
pub struct QuotaAnalysis {
    pub estimates: Vec<QuotaEstimate>,
    pub subscription_values: Vec<SubscriptionValue>,
}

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
    window_minutes: Option<i64>,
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
    window_minutes: Option<i64>,
    start_ms: i64,
    end_ms: i64,
    points: f64,
}

/// Paired `(quota_points, api_cost_usd)` observations collected for one quota window.
struct WindowSamples {
    window_minutes: Option<i64>,
    pairs: Vec<(f64, f64)>,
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

/// Runs both per-chat quota attribution and per-window subscription value extrapolation in one pass.
pub fn analyze(
    quota_rows: &[QuotaHistoryRow],
    collector_accounts: &[CollectorAccountRow],
    chat_deltas: &[ChatDeltaRow],
    now_ms: i64,
) -> QuotaAnalysis {
    let inferred_accounts = infer_collector_accounts(collector_accounts);
    let samples = dedupe_samples(quota_rows);
    let increases = detect_increases(samples, now_ms - LOOKBACK_DAYS_MS);

    let estimates = estimate_from_increases(&increases, chat_deltas, &inferred_accounts);
    let subscription_values =
        extrapolate_from_increases(&increases, chat_deltas, &inferred_accounts);

    QuotaAnalysis {
        estimates,
        subscription_values,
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
    estimate_from_increases(&increases, chat_deltas, &inferred_accounts)
}

/// Extrapolates full-window and monthly API-equivalent dollar values for each observed quota window.
pub fn extrapolate_subscription_values(
    quota_rows: &[QuotaHistoryRow],
    collector_accounts: &[CollectorAccountRow],
    chat_deltas: &[ChatDeltaRow],
    now_ms: i64,
) -> Vec<SubscriptionValue> {
    let inferred_accounts = infer_collector_accounts(collector_accounts);
    let samples = dedupe_samples(quota_rows);
    let increases = detect_increases(samples, now_ms - LOOKBACK_DAYS_MS);
    extrapolate_from_increases(&increases, chat_deltas, &inferred_accounts)
}

/// Attributes pre-validated quota increases to active chats and rolls shares into UTC hours.
fn estimate_from_increases(
    increases: &[QuotaIncrease],
    chat_deltas: &[ChatDeltaRow],
    inferred_accounts: &HashMap<(String, String, String), i64>,
) -> Vec<QuotaEstimate> {
    let mut hourly = BTreeMap::new();
    for increase in increases {
        let account = account_label(
            &increase.provider,
            increase.account_id,
            increase.provider_account_id.as_deref(),
            increase.quota_collector_id.as_deref(),
        );
        let hour_ms = increase.end_ms.div_euclid(HOUR_MS) * HOUR_MS;

        for (chat, share) in attribute_increase(increase, chat_deltas, inferred_accounts) {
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

/// Pairs validated quota increases with Tokscale API cost deltas to extrapolate 100% window value.
fn extrapolate_from_increases(
    increases: &[QuotaIncrease],
    chat_deltas: &[ChatDeltaRow],
    inferred_accounts: &HashMap<(String, String, String), i64>,
) -> Vec<SubscriptionValue> {
    let mut grouped: BTreeMap<(String, String, String, String), WindowSamples> = BTreeMap::new();

    for increase in increases {
        let Some(cost_usd) = matched_interval_cost(increase, chat_deltas, inferred_accounts) else {
            continue;
        };
        let account = account_label(
            &increase.provider,
            increase.account_id,
            increase.provider_account_id.as_deref(),
            increase.quota_collector_id.as_deref(),
        );
        let key = (
            increase.provider.clone(),
            account,
            increase.limiter.clone(),
            increase.window_name.clone(),
        );
        let entry = grouped.entry(key).or_insert_with(|| WindowSamples {
            window_minutes: increase.window_minutes,
            pairs: Vec::new(),
        });
        if entry.window_minutes.is_none() {
            entry.window_minutes = increase.window_minutes;
        }
        entry.pairs.push((increase.points, cost_usd));
    }

    grouped
        .into_iter()
        .filter_map(|((provider, account, limit, window), samples)| {
            let observed_points: f64 = samples.pairs.iter().map(|(points, _)| *points).sum();
            let observed_usd: f64 = samples.pairs.iter().map(|(_, usd)| *usd).sum();
            if !observed_points.is_finite()
                || observed_points <= 0.0
                || !observed_usd.is_finite()
                || observed_usd <= 0.0
            {
                return None;
            }

            let full_window_usd = (observed_usd / observed_points) * 100.0;
            let monthly_usd = is_weekly_window(&window, samples.window_minutes)
                .then_some(full_window_usd * WEEKS_PER_MONTH);
            let correlation = pearson_correlation(&samples.pairs);
            let warning = confidence_warning(&samples.pairs, observed_points, correlation);

            Some(SubscriptionValue {
                provider,
                account,
                limit,
                window,
                observed_points,
                observed_usd,
                sample_count: samples.pairs.len() as i64,
                full_window_usd,
                monthly_usd,
                correlation,
                warning,
            })
        })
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
                if entry.window_minutes.is_none() {
                    entry.window_minutes = row.window_minutes;
                }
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
                        window_minutes: row.window_minutes,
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

/// Finds same-window quota jumps, holding the interval start across flat polls so delayed quota ticks still capture prior chat cost.
fn detect_increases(samples: Vec<QuotaSamplePoint>, cutoff_ms: i64) -> Vec<QuotaIncrease> {
    let mut increases = Vec::new();
    let mut anchor: Option<&QuotaSamplePoint> = None;

    for curr in &samples {
        if curr.max_used != curr.min_used {
            anchor = None;
            continue;
        }

        let Some(prev) = anchor else {
            anchor = Some(curr);
            continue;
        };

        let same_series = prev.provider == curr.provider
            && prev.account_key == curr.account_key
            && prev.limiter == curr.limiter
            && prev.window_name == curr.window_name;
        if !same_series {
            anchor = Some(curr);
            continue;
        }

        // Advance consecutive idle `0% / NULL` polls so the fresh-window anchor stays current.
        if prev.min_used == 0.0
            && prev.min_reset.is_none()
            && curr.min_used == 0.0
            && curr.min_reset.is_none()
        {
            anchor = Some(curr);
            continue;
        }

        let Some(reset) = curr.min_reset else {
            anchor = Some(curr);
            continue;
        };
        if reset <= curr.time_ms {
            anchor = Some(curr);
            continue;
        }

        let fresh_window = prev.min_used == 0.0
            && prev.min_reset.is_none()
            && curr.time_ms - prev.time_ms <= MAX_FRESH_WINDOW_GAP_MS;
        let same_window = prev
            .min_reset
            .is_some_and(|prior| (reset - prior).abs() <= RESET_JITTER_MS)
            || fresh_window;
        if !same_window || curr.min_used < prev.min_used {
            anchor = Some(curr);
            continue;
        }

        // Hold `anchor` across flat readings in the same window so chats during a flat poll
        // are included when the provider's quota percentage catches up on a later poll.
        if curr.min_used == prev.min_used {
            continue;
        }

        if curr.time_ms >= cutoff_ms {
            increases.push(QuotaIncrease {
                provider_lower: curr.provider.to_ascii_lowercase(),
                provider: curr.provider.clone(),
                account_id: curr.account_id,
                provider_account_id: curr.provider_account_id.clone(),
                quota_collector_id: curr.quota_collector_id.clone(),
                quota_scope: curr.quota_scope.clone(),
                limiter: curr.limiter.clone(),
                window_name: curr.window_name.clone(),
                window_minutes: curr.window_minutes.or(prev.window_minutes),
                start_ms: prev.time_ms,
                end_ms: curr.time_ms,
                points: curr.min_used - prev.min_used,
            });
        }
        anchor = Some(curr);
    }

    increases
}

/// Collects all chat activity candidates matching `increase` within `(start_ms, end_ms]`.
fn collect_candidates(
    increase: &QuotaIncrease,
    chat_deltas: &[ChatDeltaRow],
    inferred_accounts: &HashMap<(String, String, String), i64>,
) -> Vec<CandidateChat> {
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

    candidates.into_values().collect()
}

/// Splits one quota jump across eligible chats by cost growth, falling back to unassigned on ambiguity.
fn attribute_increase(
    increase: &QuotaIncrease,
    chat_deltas: &[ChatDeltaRow],
    inferred_accounts: &HashMap<(String, String, String), i64>,
) -> Vec<(Option<ChatId>, f64)> {
    let list = collect_candidates(increase, chat_deltas, inferred_accounts);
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

/// Sums the API-equivalent cost of all eligible chats during `increase`, or `None` if incomplete.
fn matched_interval_cost(
    increase: &QuotaIncrease,
    chat_deltas: &[ChatDeltaRow],
    inferred_accounts: &HashMap<(String, String, String), i64>,
) -> Option<f64> {
    let list = collect_candidates(increase, chat_deltas, inferred_accounts);
    if list.is_empty() || list.iter().any(|candidate| !candidate.eligible) {
        return None;
    }

    let mut total = 0.0;
    for candidate in list {
        total += candidate.cost?;
    }
    (total.is_finite() && total > 0.0).then_some(total)
}

/// Returns true when a quota window represents a 7-day weekly limit.
fn is_weekly_window(window_name: &str, window_minutes: Option<i64>) -> bool {
    if window_minutes == Some(WEEK_MINUTES) {
        return true;
    }
    let lower = window_name.to_ascii_lowercase();
    lower.contains("week") || lower.contains("7d") || lower.contains("7-day")
}

/// Computes the Pearson correlation `r` between interval quota points and API cost when well-defined.
fn pearson_correlation(pairs: &[(f64, f64)]) -> Option<f64> {
    if pairs.len() < MIN_CONFIDENT_SAMPLES {
        return None;
    }
    let count = pairs.len() as f64;
    let mean_x = pairs.iter().map(|(x, _)| *x).sum::<f64>() / count;
    let mean_y = pairs.iter().map(|(_, y)| *y).sum::<f64>() / count;

    let mut cov = 0.0;
    let mut var_x = 0.0;
    let mut var_y = 0.0;
    for &(x, y) in pairs {
        let dx = x - mean_x;
        let dy = y - mean_y;
        cov += dx * dy;
        var_x += dx * dx;
        var_y += dy * dy;
    }
    if var_x <= 0.0 || var_y <= 0.0 {
        return None;
    }

    let r = (cov / (var_x * var_y).sqrt()).clamp(-1.0, 1.0);
    r.is_finite().then_some(r)
}

/// Computes the coefficient of variation of `usd / points` across intervals when `r` is undefined.
fn cost_per_point_cv(pairs: &[(f64, f64)]) -> Option<f64> {
    if pairs.len() < MIN_CONFIDENT_SAMPLES {
        return None;
    }
    let rates: Vec<f64> = pairs.iter().map(|(points, usd)| usd / points).collect();
    let count = rates.len() as f64;
    let mean = rates.iter().sum::<f64>() / count;
    if !mean.is_finite() || mean <= 0.0 {
        return None;
    }
    let variance = rates
        .iter()
        .map(|rate| {
            let diff = rate - mean;
            diff * diff
        })
        .sum::<f64>()
        / count;
    let cv = variance.sqrt() / mean;
    cv.is_finite().then_some(cv)
}

/// Produces a UI-facing warning when sample size, quota coverage, or correlation is too low.
fn confidence_warning(
    pairs: &[(f64, f64)],
    observed_points: f64,
    correlation: Option<f64>,
) -> Option<String> {
    if pairs.len() < MIN_CONFIDENT_SAMPLES {
        let suffix = if pairs.len() == 1 { "" } else { "s" };
        return Some(format!(
            "Low sample count ({} interval{suffix}); estimate may be noisy",
            pairs.len()
        ));
    }
    if observed_points < MIN_CONFIDENT_POINTS {
        return Some(format!(
            "Low quota coverage ({observed_points:.1}% observed); estimate may be noisy"
        ));
    }
    if let Some(r) = correlation {
        if r < MIN_CONFIDENT_CORRELATION {
            return Some(format!(
                "Low correlation (r = {r:.2}) between quota and API cost; estimate may be noisy"
            ));
        }
    } else if let Some(cv) = cost_per_point_cv(pairs)
        && cv > MAX_CONFIDENT_RATE_CV
    {
        return Some(format!(
            "High variance across quota samples (CV = {cv:.2}); estimate may be noisy"
        ));
    }
    None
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
                window_minutes: Some(300),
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
                window_minutes: Some(300),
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
                window_minutes: Some(300),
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
                window_minutes: Some(300),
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
                token_deltas: None,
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
                token_deltas: None,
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

    /// Verifies 5h and weekly full-window extrapolation, weekly-to-monthly projection, and clean confidence.
    #[test]
    fn extrapolates_5h_weekly_and_monthly_subscription_values() {
        let now = 1_700_000_000_000_i64;
        let reset_5h = now + 5 * HOUR_MS;
        let reset_week = now + 7 * 24 * HOUR_MS;

        let make_quota =
            |window: &str, minutes: Option<i64>, time_ms: i64, reset: i64, used: f64| {
                QuotaHistoryRow {
                    collector_id: "desktop".into(),
                    provider: "Anthropic".into(),
                    account_id: Some(1),
                    provider_account_id: Some("acct-1".into()),
                    limiter: String::new(),
                    window_name: window.into(),
                    window_minutes: minutes,
                    time_ms,
                    resets_at_ms: Some(reset),
                    used_percent: used,
                }
            };

        // 3 intervals:
        //   weekly jumps: +2%, +4%, +6% (total 12%) with API costs $4, $8, $12 (total $24) -> $200/week, $857.14/month, r = 1.0
        //   5h jumps:     +10%, +20%, +30% (total 60%) with the same API costs $4, $8, $12 -> $40/5h, monthly = None, r = 1.0
        let quota_rows = vec![
            make_quota("weekly", Some(WEEK_MINUTES), now - 300_000, reset_week, 0.0),
            make_quota("weekly", Some(WEEK_MINUTES), now - 200_000, reset_week, 2.0),
            make_quota("weekly", Some(WEEK_MINUTES), now - 100_000, reset_week, 6.0),
            make_quota("weekly", Some(WEEK_MINUTES), now, reset_week, 12.0),
            make_quota("5h", Some(300), now - 300_000, reset_5h, 0.0),
            make_quota("5h", Some(300), now - 200_000, reset_5h, 10.0),
            make_quota("5h", Some(300), now - 100_000, reset_5h, 30.0),
            make_quota("5h", Some(300), now, reset_5h, 60.0),
        ];
        let collector_accounts = vec![CollectorAccountRow {
            collector_id: "desktop".into(),
            provider: "Anthropic".into(),
            account_id: Some(1),
            provider_account_id: Some("acct-1".into()),
        }];
        let make_delta = |session: &str, observed_at_ms: i64, cost: f64| ChatDeltaRow {
            collector_id: "desktop".into(),
            client: "claude-code".into(),
            session_id: Some(session.into()),
            model: "claude-sonnet-4".into(),
            model_provider: Some("anthropic".into()),
            account_id: None,
            observed_at_ms,
            total_tokens: 2_000,
            prior_tokens: Some(1_000),
            token_deltas: None,
            cost_delta: Some(cost),
        };
        let chat_deltas = vec![
            make_delta("s1", now - 250_000, 4.0),
            // Two concurrent chats in the second interval sum to $8.00.
            make_delta("s1", now - 150_000, 3.0),
            make_delta("s2", now - 140_000, 5.0),
            make_delta("s2", now - 50_000, 12.0),
        ];

        let values =
            extrapolate_subscription_values(&quota_rows, &collector_accounts, &chat_deltas, now);
        assert_eq!(values.len(), 2);

        let five_hour = values.iter().find(|v| v.window == "5h").unwrap();
        assert!((five_hour.observed_points - 60.0).abs() < 1e-9);
        assert!((five_hour.observed_usd - 24.0).abs() < 1e-9);
        assert_eq!(five_hour.sample_count, 3);
        assert!((five_hour.full_window_usd - 40.0).abs() < 1e-9);
        assert!(five_hour.monthly_usd.is_none());
        assert!(five_hour.correlation.unwrap() > 0.999);
        assert!(five_hour.warning.is_none());

        let weekly = values.iter().find(|v| v.window == "weekly").unwrap();
        assert!((weekly.observed_points - 12.0).abs() < 1e-9);
        assert!((weekly.observed_usd - 24.0).abs() < 1e-9);
        assert_eq!(weekly.sample_count, 3);
        assert!((weekly.full_window_usd - 200.0).abs() < 1e-9);
        assert!((weekly.monthly_usd.unwrap() - (200.0 * 30.0 / 7.0)).abs() < 1e-9);
        assert!(weekly.correlation.unwrap() > 0.999);
        assert!(weekly.warning.is_none());
    }

    /// Verifies that low sample counts and low correlation both still extrapolate and emit warnings.
    #[test]
    fn emits_warnings_for_low_samples_and_low_correlation() {
        let now = 1_700_000_000_000_i64;
        let reset = now + 7 * 24 * HOUR_MS;
        let collector_accounts = vec![CollectorAccountRow {
            collector_id: "desktop".into(),
            provider: "Codex".into(),
            account_id: Some(1),
            provider_account_id: Some("acct-1".into()),
        }];

        // Case 1: single small sample -> still extrapolates, warns about low sample count.
        let single_quota = vec![
            QuotaHistoryRow {
                collector_id: "desktop".into(),
                provider: "Codex".into(),
                account_id: Some(1),
                provider_account_id: Some("acct-1".into()),
                limiter: String::new(),
                window_name: "weekly".into(),
                window_minutes: None,
                time_ms: now - 60_000,
                resets_at_ms: Some(reset),
                used_percent: 0.0,
            },
            QuotaHistoryRow {
                collector_id: "desktop".into(),
                provider: "Codex".into(),
                account_id: Some(1),
                provider_account_id: Some("acct-1".into()),
                limiter: String::new(),
                window_name: "weekly".into(),
                window_minutes: None,
                time_ms: now,
                resets_at_ms: Some(reset),
                used_percent: 1.0,
            },
        ];
        let single_delta = vec![ChatDeltaRow {
            collector_id: "desktop".into(),
            client: "codex".into(),
            session_id: Some("s1".into()),
            model: "gpt-5".into(),
            model_provider: Some("openai".into()),
            account_id: None,
            observed_at_ms: now - 30_000,
            total_tokens: 2_000,
            prior_tokens: Some(1_000),
            token_deltas: None,
            cost_delta: Some(2.5),
        }];
        let single_values =
            extrapolate_subscription_values(&single_quota, &collector_accounts, &single_delta, now);
        assert_eq!(single_values.len(), 1);
        assert!((single_values[0].full_window_usd - 250.0).abs() < 1e-9);
        assert!(single_values[0].correlation.is_none());
        assert!(
            single_values[0]
                .warning
                .as_deref()
                .is_some_and(|w| w.contains("Low sample count"))
        );

        // Case 2: 3 samples with >=5% coverage, but negatively correlated -> warns about low r.
        let noisy_quota = vec![
            QuotaHistoryRow {
                collector_id: "desktop".into(),
                provider: "Codex".into(),
                account_id: Some(1),
                provider_account_id: Some("acct-1".into()),
                limiter: String::new(),
                window_name: "weekly".into(),
                window_minutes: None,
                time_ms: now - 300_000,
                resets_at_ms: Some(reset),
                used_percent: 0.0,
            },
            QuotaHistoryRow {
                collector_id: "desktop".into(),
                provider: "Codex".into(),
                account_id: Some(1),
                provider_account_id: Some("acct-1".into()),
                limiter: String::new(),
                window_name: "weekly".into(),
                window_minutes: None,
                time_ms: now - 200_000,
                resets_at_ms: Some(reset),
                used_percent: 2.0,
            },
            QuotaHistoryRow {
                collector_id: "desktop".into(),
                provider: "Codex".into(),
                account_id: Some(1),
                provider_account_id: Some("acct-1".into()),
                limiter: String::new(),
                window_name: "weekly".into(),
                window_minutes: None,
                time_ms: now - 100_000,
                resets_at_ms: Some(reset),
                used_percent: 6.0,
            },
            QuotaHistoryRow {
                collector_id: "desktop".into(),
                provider: "Codex".into(),
                account_id: Some(1),
                provider_account_id: Some("acct-1".into()),
                limiter: String::new(),
                window_name: "weekly".into(),
                window_minutes: None,
                time_ms: now,
                resets_at_ms: Some(reset),
                used_percent: 12.0,
            },
        ];
        let noisy_deltas = vec![
            ChatDeltaRow {
                collector_id: "desktop".into(),
                client: "codex".into(),
                session_id: Some("s1".into()),
                model: "gpt-5".into(),
                model_provider: Some("openai".into()),
                account_id: None,
                observed_at_ms: now - 250_000,
                total_tokens: 2_000,
                prior_tokens: Some(1_000),
                token_deltas: None,
                cost_delta: Some(20.0),
            },
            ChatDeltaRow {
                collector_id: "desktop".into(),
                client: "codex".into(),
                session_id: Some("s1".into()),
                model: "gpt-5".into(),
                model_provider: Some("openai".into()),
                account_id: None,
                observed_at_ms: now - 150_000,
                total_tokens: 3_000,
                prior_tokens: Some(2_000),
                token_deltas: None,
                cost_delta: Some(10.0),
            },
            ChatDeltaRow {
                collector_id: "desktop".into(),
                client: "codex".into(),
                session_id: Some("s1".into()),
                model: "gpt-5".into(),
                model_provider: Some("openai".into()),
                account_id: None,
                observed_at_ms: now - 50_000,
                total_tokens: 4_000,
                prior_tokens: Some(3_000),
                token_deltas: None,
                cost_delta: Some(2.0),
            },
        ];
        let noisy_values =
            extrapolate_subscription_values(&noisy_quota, &collector_accounts, &noisy_deltas, now);
        assert_eq!(noisy_values.len(), 1);
        assert!(noisy_values[0].correlation.unwrap() < 0.0);
        assert!(
            noisy_values[0]
                .warning
                .as_deref()
                .is_some_and(|w| w.contains("Low correlation"))
        );
    }

    /// Ensures a stale `0%` reading with no reset timestamp cannot span an offline gap into today's window.
    #[test]
    fn ignores_stale_zero_reading_across_offline_gap() {
        let now = 1_800_000_000_000_i64;
        let reset = now + 5 * HOUR_MS;
        let collector_accounts = vec![CollectorAccountRow {
            collector_id: "desktop".into(),
            provider: "Codex".into(),
            account_id: Some(1),
            provider_account_id: Some("acct-1".into()),
        }];
        let stale_quota = vec![
            QuotaHistoryRow {
                collector_id: "desktop".into(),
                provider: "Codex".into(),
                account_id: Some(1),
                provider_account_id: Some("acct-1".into()),
                limiter: "primary".into(),
                window_name: "5h".into(),
                window_minutes: Some(300),
                time_ms: now - 10 * 24 * HOUR_MS,
                resets_at_ms: None,
                used_percent: 0.0,
            },
            QuotaHistoryRow {
                collector_id: "desktop".into(),
                provider: "Codex".into(),
                account_id: Some(1),
                provider_account_id: Some("acct-1".into()),
                limiter: "primary".into(),
                window_name: "5h".into(),
                window_minutes: Some(300),
                time_ms: now,
                resets_at_ms: Some(reset),
                used_percent: 30.0,
            },
        ];
        let deltas = vec![ChatDeltaRow {
            collector_id: "desktop".into(),
            client: "codex".into(),
            session_id: Some("offline-chat".into()),
            model: "gpt-5".into(),
            model_provider: Some("openai".into()),
            account_id: None,
            observed_at_ms: now - 5 * 24 * HOUR_MS,
            total_tokens: 100_000,
            prior_tokens: Some(0),
            token_deltas: None,
            cost_delta: Some(50.0),
        }];

        let analysis = analyze(&stale_quota, &collector_accounts, &deltas, now);
        assert!(analysis.estimates.is_empty());
        assert!(analysis.subscription_values.is_empty());
    }

    /// Verifies that chat cost incurred during flat quota polls is captured when the quota tick arrives later.
    #[test]
    fn captures_chat_cost_across_flat_quota_polls() {
        let now = 1_800_000_000_000_i64;
        let reset = now + 7 * 24 * HOUR_MS;
        let collector_accounts = vec![CollectorAccountRow {
            collector_id: "desktop".into(),
            provider: "Antigravity".into(),
            account_id: Some(1),
            provider_account_id: Some("gemini-models".into()),
        }];
        let make_quota = |offset_ms: i64, used_percent: f64| QuotaHistoryRow {
            collector_id: "desktop".into(),
            provider: "Antigravity".into(),
            account_id: Some(1),
            provider_account_id: Some("gemini-models".into()),
            limiter: String::new(),
            window_name: "weekly".into(),
            window_minutes: Some(WEEK_MINUTES),
            time_ms: now + offset_ms,
            resets_at_ms: Some(reset),
            used_percent,
        };
        let make_delta = |offset_ms: i64, total: i64, prior: i64, cost: f64| ChatDeltaRow {
            collector_id: "desktop".into(),
            client: "antigravity-cli".into(),
            session_id: Some("s1".into()),
            model: "gemini-3.1-pro".into(),
            model_provider: Some("google".into()),
            account_id: None,
            observed_at_ms: now + offset_ms,
            total_tokens: total,
            prior_tokens: Some(prior),
            token_deltas: None,
            cost_delta: Some(cost),
        };

        // Quota lags one poll behind chat turns:
        // -240s: 10.0% -> -180s: 10.0% ($2.00 turn) -> -120s: 11.5% ($0.10 turn)
        // -> -60s: 11.5% ($1.50 turn) -> 0s: 13.0% (idle)
        let quota_rows = vec![
            make_quota(-240_000, 10.0),
            make_quota(-180_000, 10.0),
            make_quota(-120_000, 11.5),
            make_quota(-60_000, 11.5),
            make_quota(0, 13.0),
        ];
        let deltas = vec![
            make_delta(-200_000, 2_000, 1_000, 2.0),
            make_delta(-150_000, 2_100, 2_000, 0.1),
            make_delta(-90_000, 3_600, 2_100, 1.5),
        ];

        let values =
            extrapolate_subscription_values(&quota_rows, &collector_accounts, &deltas, now);
        assert_eq!(values.len(), 1);
        assert!((values[0].observed_points - 3.0).abs() < 1e-9);
        assert!((values[0].observed_usd - 3.6).abs() < 1e-9);
        assert!((values[0].full_window_usd - 120.0).abs() < 1e-9);
    }
}
